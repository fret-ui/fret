use super::super::{get_str, panels, plugins};
use fret_core::{ActionId, UiValue};
use fret_inspector::DocumentId;

#[test]
fn macos_menu_dispatches_while_scene_is_hidden_and_rejects_retired_bars() -> Result<()> {
    use fret_host::services::{MenuActivation, RecordingMenuProvider};
    let (mut editor, mut scene, mut console, mut preview) = HeadlessEditor::new()?;
    let (mut session, items) = editor_workspace(None)?;
    let (mut dock, _) = docking::read_document(&session.snapshot_workspace()?)?;
    let menus = RecordingMenuProvider::default();
    editor.app.dock_items = Some(items);
    editor
        .app
        .workspace
        .studio
        .services
        .menu()
        .set_provider(menus.clone());
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let toggle = scene
        .store
        .action_interner()
        .lookup("editor.toggle_snap")
        .unwrap();
    let wake = |editor: &mut HeadlessEditor, scene: &mut HostedSurface, revision| {
        menus.activate(MenuActivation::new("bar", toggle, revision));
        editor.app.on_native_menu(SCENE, scene);
        if scene.store.has_pending_publication(&scene.tree) {
            let mut response = InputResponse::default();
            scene.settle_input_with_app(
                editor.app.as_mut(),
                &mut Default::default(),
                (PRIMARY, SCENE),
                None,
                &mut response,
                &mut editor.text,
            );
            assert!(!response.suppressed);
        }
    };
    let bounds = LogicalRect::new(0., 0., SIZE[0].into(), SIZE[1].into())?;
    for (id, item, ui) in [
        (CONSOLE, items.console, &mut console),
        (PREVIEW, items.preview, &mut preview),
    ] {
        dock.activate_item(item)?;
        let solved = dock_frame(&dock, &mut DockChromeState::new(), bounds)?;
        assert_eq!(docking::presented_floating(&solved, items.scene), None);
        assert_eq!(docking::presented_floating(&solved, item), Some(false));
        editor.app.dock_presented(PRIMARY, &solved);
        editor.frame(id, ui, SIZE, Duration::ZERO)?;
        let previous = menus.bars().last().unwrap().0;
        editor.app.workspace.focus(panels::Focus::Panel(id));
        editor.app.refresh_native_menu(SCENE, &mut scene);
        let before = editor.app.workspace.snap(&scene);
        let current = menus.bars().last().unwrap().0;
        assert_ne!(previous, current);
        wake(&mut editor, &mut scene, previous);
        assert_eq!(editor.app.workspace.snap(&scene), before);
        wake(&mut editor, &mut scene, current);
        assert_ne!(editor.app.workspace.snap(&scene), before);
        wake(&mut editor, &mut scene, current);
        assert_ne!(editor.app.workspace.snap(&scene), before);
    }
    let retired = menus.bars().last().unwrap().0;
    editor.app.workspace.activate(&mut scene, DocumentId(2))?;
    assert!(menus.menu_bar_clears() > 0);
    let before = editor.app.workspace.snap(&scene);
    wake(&mut editor, &mut scene, retired);
    assert_eq!(editor.app.workspace.snap(&scene), before);
    Ok(())
}

#[test]
fn native_menu_commands_route_to_the_scene_and_retire_document_dialogs() -> Result<()> {
    use fret_host::services::{
        FileDialogKind, FileDialogOutcome, MenuActivation, QueuedFileDialogProvider,
        RecordingMenuProvider,
    };

    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let menus = RecordingMenuProvider::default();
    let dialogs = QueuedFileDialogProvider::default();
    let services = &mut editor.app.workspace.studio.services;
    services.menu().set_provider(menus.clone());
    services.file_dialog().set_provider(dialogs.clone());
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let select = |ui: &HostedSurface, name: &str| {
        let bars = menus.bars();
        let (revision, bar) = bars.last().unwrap();
        let command = ui.store.action_interner().lookup(name).unwrap();
        menus.activate(MenuActivation::new(bar.id(), command, *revision));
    };
    let snap = editor.app.workspace.snap(&scene);
    select(&scene, "editor.toggle_snap");
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    assert_ne!(editor.app.workspace.snap(&scene), snap);

    select(&scene, "editor.open_document");
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let (open, request) = dialogs.opened().remove(0);
    assert_eq!(request.kind(), FileDialogKind::OpenSingle);
    assert_eq!(request.filters()[0].extensions(), &["fret", "json"]);
    select(&scene, "editor.save_document_as");
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let (save, request) = dialogs.opened().pop().unwrap();
    assert_eq!(request.kind(), FileDialogKind::Save);
    assert_eq!(dialogs.cancelled(), [open]);

    editor.app.workspace.activate(&mut scene, DocumentId(2))?;
    assert_eq!(dialogs.cancelled(), [open, save]);
    let services = &mut editor.app.workspace.studio.services;
    assert_eq!(services.file_dialog().pending_count(), 0);
    dialogs.complete(save, FileDialogOutcome::Error("late reply".into()));
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    assert_ne!(get_str(&scene.store, "editor.status"), Some("late reply"));
    Ok(())
}

#[test]
fn identical_document_menus_reject_callbacks_from_previous_focus() -> Result<()> {
    use fret_host::services::{MenuActivation, RecordingMenuProvider};

    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let menus = RecordingMenuProvider::default();
    editor
        .app
        .workspace
        .studio
        .services
        .menu()
        .set_provider(menus.clone());
    editor
        .app
        .workspace
        .document
        .get_mut(DocumentId(1))
        .unwrap()
        .toggle_visibility(0)?;
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let first = menus.bars().last().unwrap().0;
    editor.app.workspace.activate(&mut scene, DocumentId(2))?;
    editor
        .app
        .workspace
        .document
        .get_mut(DocumentId(2))
        .unwrap()
        .toggle_visibility(0)?;
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let second = menus.bars().last().unwrap().0;
    assert_ne!(first, second);
    let undo = scene.store.action_interner().lookup("editor.undo").unwrap();
    menus.activate(MenuActivation::new("bar", undo, first));
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    assert_eq!(
        editor
            .app
            .workspace
            .document
            .get(DocumentId(2))
            .unwrap()
            .history
            .undo_len(),
        1
    );
    menus.activate(MenuActivation::new("bar", undo, second));
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    assert_eq!(
        editor
            .app
            .workspace
            .document
            .get(DocumentId(2))
            .unwrap()
            .history
            .undo_len(),
        0
    );
    Ok(())
}

#[test]
fn native_context_dismissal_clears_editor_context_and_rejects_late_callback() -> Result<()> {
    use std::sync::Arc;

    use fret_host::services::{MenuActivation, RecordingMenuProvider};

    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let menus = RecordingMenuProvider::default();
    let studio = &mut editor.app.workspace.studio;
    studio.services.menu().set_provider(menus.clone());
    let context = Arc::new(
        scene
            .tree
            .capture_command_context(scene.root, fret_core::SeatId::PRIMARY, None)
            .ok_or("missing command context")?,
    );
    let menu = studio.project_menu(&scene.tree, &context, "properties");
    let revision = studio
        .services
        .menu()
        .show_context_menu([20., 40.], &menu)
        .ok_or("native context menu unavailable")?;
    studio.native_context = Some(Arc::clone(&context));
    menus.os_dismiss("properties", revision);
    studio.poll_platform(&mut scene);
    assert!(studio.native_context.is_none());
    menus.activate(MenuActivation::new("properties", ActionId(1), revision));
    studio.poll_platform(&mut scene);
    assert!(studio.native_context.is_none());
    Ok(())
}

#[test]
fn system_eyedropper_commits_tint_and_retires_when_the_popup_closes() -> Result<()> {
    use fret_host::services::{EyedropperOutcome, MockEyedropperProvider};
    use fret_render::Color;

    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let provider = MockEyedropperProvider::default();
    let services = &mut editor.app.workspace.studio.services;
    services.eyedropper().set_provider(provider.clone());
    let begin = |editor: &mut HeadlessEditor, ui: &mut HostedSurface| -> Result<()> {
        let trigger = super::super::color_trigger(ui)?;
        click(editor, SCENE, ui, trigger)?;
        editor.frame(SCENE, ui, SIZE, Duration::from_millis(200))?;
        let button = labelled(ui, "Eyedropper")?;
        click(editor, SCENE, ui, button)?;
        Ok(())
    };
    let before = editor.app.workspace.document.targets.objects[0].tint;
    let undo = editor.app.workspace.document.history.undo_len();
    begin(&mut editor, &mut scene)?;
    let color = Color {
        r: 0.25,
        g: 0.75,
        b: 0.5,
        a: 0.0,
    };
    let expected = Color {
        a: before.a,
        ..color
    };
    assert_eq!(provider.started().len(), 1);
    provider.complete(provider.started()[0], EyedropperOutcome::Sampled(color));
    editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
    let document = &editor.app.workspace.document;
    assert_eq!(document.targets.objects[0].tint, expected);
    assert_eq!(document.history.undo_len(), undo + 1);
    let rows = scene.store.find_path("editor.inspector_rows").unwrap();
    let tint = scene
        .store
        .get(rows)
        .and_then(UiValue::as_list)
        .unwrap()
        .iter()
        .filter_map(UiValue::as_object)
        .find(|row| row.get("path").and_then(UiValue::as_str) == Some(model::TINT))
        .and_then(|row| row.get("color_value"))
        .and_then(UiValue::as_color);
    assert_eq!(tint, Some(expected));

    begin(&mut editor, &mut scene)?;
    assert_eq!(provider.started().len(), 2);
    let pending = provider.started()[1];
    let panel = find(&scene, "color-picker-panel")?;
    assert!(scene.tree.close_layer(panel));
    provider.complete(pending, EyedropperOutcome::Sampled(before));
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    assert_eq!(provider.cancelled(), [pending]);
    assert_eq!(
        editor.app.workspace.document.targets.objects[0].tint,
        expected
    );
    Ok(())
}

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
            .label(),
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
    assert!(document.reparent(&[3, 6, 9], 1, model::hierarchy::Destination::Inside)?);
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
            view.row(&RowKey::Uint(child).focus_key()).unwrap().parent(),
            Some(&RowKey::Uint(1).focus_key())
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
    let ta = docs.get_mut(a).unwrap().begin_save().unwrap();
    let tb = docs.get_mut(b).unwrap().begin_save().unwrap();
    assert_ne!(ta, tb);
    assert!(!docs.get_mut(a).unwrap().history.complete_save(tb));
    assert!(docs.get(a).unwrap().history.is_dirty());
    assert!(docs.get_mut(a).unwrap().history.complete_save(ta));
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
    scene
        .tree
        .set_shortcut_platform(fret_core::ShortcutPlatform::Control);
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
    assert_eq!(
        command_row(&scene, label).unwrap()["shortcut"].as_str(),
        Some("Ctrl+Shift+M")
    );
    let toggle = scene
        .store
        .action_interner()
        .lookup(plugins::asset_dependencies::TOGGLE)
        .unwrap();
    let chord = fret_core::KeyChord::single(fret_core::ShortcutStroke {
        primary: true,
        stroke: KeyStroke::logical(
            KeyCode::Character("k".into()),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        ),
    });
    assert!(scene.tree.commands_mut().remap(toggle, Some(chord)));
    editor.app.workspace.focus(panels::Focus::Outliner);
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let row = command_row(&scene, label).unwrap();
    assert_eq!(row["disabled"].as_bool(), Some(true));
    assert_eq!(row["shortcut"].as_str(), Some("Ctrl+Shift+K"));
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
    let stage = editor
        .app
        .edit_catalog(|catalog| catalog.remove(STAGE))
        .unwrap();
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    assert_eq!(status(ui).as_deref(), Some("Missing"));
    editor.app.edit_catalog(|catalog| catalog.insert(stage))?;
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    assert_eq!(status(ui).as_deref(), Some("Resolved"));
    editor.dispatch(id, ui, InputEvent::WindowFocus(true))?;
    assert_eq!(
        editor.app.workspace.studio.commands.context().focus,
        panels::Focus::Panel(id)
    );
    key(
        &mut editor,
        id,
        ui,
        KeyCode::Character("p".into()),
        Modifiers {
            shift: true,
            ..primary()
        },
    )?;
    assert!(
        editor.app.workspace.pending_palette.is_some(),
        "plugin shortcut not routed"
    );
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    assert!(editor.app.workspace.origin.is_some());
    editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
    let durable = editor.app.layout.as_ref().unwrap().dock.durable_version();
    let dir = tempfile::tempdir()?;
    editor
        .app
        .enable_autosave(dir.path().join("workspace.json"), durable);
    assert!(!editor.app.wants_workspace_snapshot(durable));
    submit_palette(&mut editor, &mut scene, "Missing only")?;
    assert!(editor.app.wants_workspace_snapshot(durable));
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
            .clip()
    });
    assert!(a.width > 0. && b.width > 0.);
    assert!(a.x + a.width <= b.x);
    assert!(a.intersection(b).is_none());
    Ok(())
}

#[test]
fn gradient_survives_document_round_trip() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let ramp = find(&scene, "gradient-ramp")?;
    let original = editor.app.workspace.document.gradient.snapshot();
    assert!(scene.tree.set_focus_in(scene.root, ramp));
    key(
        &mut editor,
        SCENE,
        &mut scene,
        KeyCode::Insert,
        Default::default(),
    )?;
    let ws = &mut editor.app.workspace;
    let edited = ws.document.gradient.snapshot();
    assert_ne!(original, edited);
    assert!(ws.document.history.is_dirty());
    ws.activate(&mut scene, DocumentId(2))?;
    assert_eq!(ws.canvas.gradient.snapshot(), original);
    assert!(ws.document.any_dirty());
    ws.activate(&mut scene, DocumentId(1))?;
    assert_eq!(ws.canvas.gradient.snapshot(), edited);
    assert_eq!(ws.document.history.undo_len(), 1);
    assert!(ws.replay(&mut scene, super::super::HistoryDirection::Undo)?);
    assert_eq!(ws.canvas.gradient.snapshot(), original);
    assert!(!ws.document.any_dirty());
    Ok(())
}

fn shortcut(
    editor: &mut HeadlessEditor,
    id: SurfaceId,
    ui: &mut HostedSurface,
    letter: &str,
) -> Result<Vec<HostCommand>> {
    key(
        editor,
        id,
        ui,
        KeyCode::Character(letter.into()),
        Modifiers {
            shift: true,
            ..primary()
        },
    )
}

#[test]
fn inspector_command_uses_exact_target() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let label = editor
        .app
        .workspace
        .hierarchy
        .row_part(&RowKey::Uint(7), "label")
        .unwrap();
    click(&mut editor, SCENE, &mut scene, label)?;
    let id = editor.app.workspace.panels.id(panels::ACTIVE).unwrap();
    let ui = surfaces.get_mut(&id).unwrap();
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    shortcut(&mut editor, id, ui, "p")?;
    editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
    let ctx = editor.app.workspace.studio.commands.context();
    assert_eq!(ctx.surface, id);
    assert_eq!(&*ctx.targets, &[TargetId(7)]);
    submit_palette(&mut editor, &mut scene, "Toggle inspected visibility")?;
    for object in &editor.app.workspace.document.targets.objects {
        assert_eq!(object.visible, object.id != 7);
    }
    Ok(())
}

#[test]
fn scene_shortcut_retires_foreign_inspector_context() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let ws = &mut editor.app.workspace;
    let id = ws.panels.id(panels::PINNED).unwrap();
    ws.document.toggle_visibility(1)?;
    ws.activate(&mut scene, DocumentId(2))?;
    ws.document.toggle_visibility(2)?;
    for letter in ["s", "z"] {
        editor.dispatch(
            id,
            surfaces.get_mut(&id).unwrap(),
            InputEvent::WindowFocus(true),
        )?;
        assert_eq!(
            editor.app.workspace.studio.commands.context().document,
            DocumentId(1)
        );
        let assets = find(&scene, "assets-listbox")?;
        assert!(scene.tree.set_focus_in(scene.root, assets));
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Character(letter.into()),
            primary(),
        )?;
        let ws = &editor.app.workspace;
        assert_eq!(ws.studio.commands.context().document, DocumentId(2));
        assert!(ws.document.get(DocumentId(1)).unwrap().history.is_dirty());
        assert_eq!(
            ws.document.get(DocumentId(1)).unwrap().history.undo_len(),
            1
        );
        assert_eq!(ws.document.history.is_dirty(), letter == "z");
    }
    assert_eq!(editor.app.workspace.document.history.undo_len(), 0);
    Ok(())
}

#[test]
fn palette_opens_from_every_focused_surface() -> Result<()> {
    let (mut editor, mut scene, logs, preview) = HeadlessEditor::new()?;
    plugins::register(&mut editor.app.workspace.panels)?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    surfaces.extend([(CONSOLE, logs), (PREVIEW, preview)]);
    editor.app.workspace.activate(&mut scene, DocumentId(2))?;
    let pinned = editor.app.workspace.panels.id(panels::PINNED).unwrap();
    assert_eq!(surfaces.len(), 5);
    for (id, mut ui) in surfaces {
        editor.dispatch(id, &mut ui, InputEvent::WindowFocus(true))?;
        let commands = shortcut(&mut editor, id, &mut ui, "p")?;
        assert!(
            commands
                .iter()
                .any(|c| matches!(c, HostCommand::Show(SCENE))),
            "{id:?}"
        );
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
        let ctx = editor.app.workspace.studio.commands.context();
        assert_eq!(ctx.surface, id);
        assert_eq!(ctx.document, DocumentId(if id == pinned { 1 } else { 2 }));
        assert_eq!(scene.tree.focused(), Some(palette_search(&scene)?));
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Escape,
            Default::default(),
        )?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
    }
    Ok(())
}

#[test]
fn t04_real_enter_commit_and_filtered_replay() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    for filtered in [false, true] {
        if filtered {
            keyed_click(&mut editor, SCENE, &mut scene, "outline-search")?;
            enter(&mut editor, SCENE, &mut scene, "Antenna")?;
        }
        let old = editor.app.workspace.document.targets.objects[7]
            .name
            .clone();
        let new = if filtered {
            "Filtered antenna"
        } else {
            "Antenna X"
        };
        let label = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(7), "label")
            .unwrap();
        click(&mut editor, SCENE, &mut scene, label)?;
        for (operation, expected) in [("edit", new), ("z", &*old), ("y", new)] {
            let before = editor.app.workspace.hierarchy.work;
            if operation == "edit" {
                key(
                    &mut editor,
                    SCENE,
                    &mut scene,
                    KeyCode::Function(2),
                    Default::default(),
                )?;
                enter(&mut editor, SCENE, &mut scene, new)?;
            } else {
                key(
                    &mut editor,
                    SCENE,
                    &mut scene,
                    KeyCode::Character(operation.into()),
                    primary(),
                )?;
            }
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
            let ws = &editor.app.workspace;
            assert_eq!(ws.document.targets.objects[7].name, expected);
            let after = ws.hierarchy.work;
            assert_eq!(after.reset_count - before.reset_count, 0);
            assert_eq!(after.delta_commit_count - before.delta_commit_count, 1);
            assert_eq!(after.projected_rows - before.projected_rows, 1);
            assert_eq!(after.slot_validations - before.slot_validations, 1);
        }
    }
    Ok(())
}

#[test]
fn filtered_drag_uses_captured_keys() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    for id in [3, 6, 10] {
        editor
            .app
            .workspace
            .document
            .rename(id, &format!("Match {id}"))?;
    }
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    keyed_click(&mut editor, SCENE, &mut scene, "outline-search")?;
    enter(&mut editor, SCENE, &mut scene, "Match")?;
    let select = |scene: &mut HostedSurface, ids: &[u64]| {
        super::super::set_value(
            &mut scene.store,
            "editor.outliner_selection",
            UiValue::List(ids.iter().copied().map(UiValue::from).collect()),
        )
    };
    select(&mut scene, &[3, 6, 9]);
    editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(300))?;
    let rows = &editor.app.workspace.hierarchy;
    assert!(rows.row(9).is_none());
    let start = center(&scene, rows.row(3).unwrap());
    let end = center(&scene, rows.row(10).unwrap());
    point(
        &mut editor,
        SCENE,
        &mut scene,
        PointerPhase::Down(PointerButton::Primary),
        start,
    )?;
    point(
        &mut editor,
        SCENE,
        &mut scene,
        PointerPhase::Move([end[0] - start[0], end[1] - start[1]]),
        end,
    )?;
    assert!(scene.tree.drag_over().is_some());
    select(&mut scene, &[3, 9]);
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    point(
        &mut editor,
        SCENE,
        &mut scene,
        PointerPhase::Up(PointerButton::Primary),
        end,
    )?;
    let objects = &editor.app.workspace.document.targets.objects;
    assert_eq!(objects[3].parent, Some(10));
    assert_eq!(objects[6].parent, Some(10));
    assert_eq!(objects[9].parent, Some(8));
    Ok(())
}

#[test]
fn outliner_round_trip_retires_rename_and_restores_view() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let fold = editor
        .app
        .workspace
        .hierarchy
        .row_part(&RowKey::Uint(10), "trigger")
        .unwrap();
    click(&mut editor, SCENE, &mut scene, fold)?;
    let panel = editor.app.workspace.hierarchy.panel;
    assert!(scene.tree.set_scroll_offset(panel, [0., 70.]));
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
        Default::default(),
    )?;
    editor.dispatch(SCENE, &mut scene, InputEvent::TextCommit("stale".into()))?;
    let input = scene.tree.focused().unwrap();
    let offset = scene.tree.scroll_offset(panel);
    editor.app.workspace.activate(&mut scene, DocumentId(2))?;
    assert!(scene.tree.kind(input).is_none());
    key(
        &mut editor,
        SCENE,
        &mut scene,
        KeyCode::Enter,
        Default::default(),
    )?;
    assert_eq!(
        editor.app.workspace.document.targets.objects[7].name,
        "Antenna"
    );
    assert!(
        editor
            .app
            .workspace
            .hierarchy
            .view()
            .row(&RowKey::Uint(10).focus_key())
            .unwrap()
            .expanded()
    );
    editor.app.workspace.activate(&mut scene, DocumentId(1))?;
    for _ in 0..3 {
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    }
    let ws = &editor.app.workspace;
    assert_eq!(ws.selected, [TargetId(7)]);
    assert!(
        !ws.hierarchy
            .view()
            .row(&RowKey::Uint(10).focus_key())
            .unwrap()
            .expanded()
    );
    assert_eq!(scene.tree.scroll_offset(ws.hierarchy.panel), offset);
    Ok(())
}

#[test]
fn deleted_target_and_closed_document_retire_pins() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let [pin, follow] =
        [panels::PINNED, panels::ACTIVE].map(|key| editor.app.workspace.panels.id(key).unwrap());
    assert!(editor.app.workspace.document.delete(&[0])?);
    for id in [pin, follow] {
        editor.frame(
            id,
            surfaces.get_mut(&id).unwrap(),
            [452, 840],
            Duration::ZERO,
        )?;
    }
    let ws = &mut editor.app.workspace;
    assert_eq!(
        ws.panels.instances[&pin].status,
        panels::Status::TargetDeleted
    );
    assert_eq!(
        ws.panels
            .instances
            .get_mut(&follow)
            .unwrap()
            .inspector()
            .unwrap()
            .targets(),
        Vec::<TargetId>::new()
    );
    assert_eq!(
        ws.panels.instances[&follow].status,
        panels::Status::NoSelection
    );
    assert_eq!(
        get_str(&surfaces[&follow].store, "editor.panel_caption"),
        Some("No selection")
    );
    ws.focus(panels::Focus::Inspector(panels::DocumentBinding::Pinned(
        DocumentId(1),
    )));
    assert!(ws.studio.commands.context().targets.is_empty());
    assert!(ws.replay(&mut scene, super::super::HistoryDirection::Undo)?);
    let ui = surfaces.get_mut(&pin).unwrap();
    editor.frame(pin, ui, [452, 840], Duration::ZERO)?;
    assert_eq!(
        editor.app.workspace.panels.instances[&pin].status,
        panels::Status::Ready
    );
    palette(&mut editor, &mut scene, "Close document")?;
    editor.frame(pin, ui, [452, 840], Duration::ZERO)?;
    let ws = &editor.app.workspace;
    assert!(ws.document.get(DocumentId(1)).is_none());
    assert_eq!(
        ws.panels.instances[&pin].status,
        panels::Status::DocumentUnavailable
    );
    assert_eq!(
        get_str(&ui.store, "editor.panel_caption"),
        Some("Document unavailable")
    );
    keyed_click(&mut editor, pin, ui, "panel-unpin")?;
    assert_eq!(
        editor.app.workspace.panels.instances[&pin].binding,
        panels::DocumentBinding::FollowActive
    );
    assert_eq!(
        get_str(&ui.store, "editor.panel_caption"),
        Some("Active: Orbital Rig")
    );
    Ok(())
}

#[test]
fn catalog_change_invalidates_all_consumers() -> Result<()> {
    use fret_inspector::asset::AssetCatalog;
    let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
    plugins::register(&mut editor.app.workspace.panels)?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    editor.choose_stage(&mut preview)?;
    let old = editor.app.workspace.studio.catalog.stamp();
    let replacement =
        AssetCatalog::new(super::super::studio::project_assets().map(|mut asset| {
            if asset.id == STAGE {
                asset.reference = "alternate".into();
                asset.name = "Alternate".into();
            }
            asset
        }))?;
    assert_eq!(old.1, replacement.revision());
    editor.app.edit_catalog(|catalog| *catalog = replacement);
    let ws = &editor.app.workspace;
    assert_ne!(old, ws.studio.catalog.stamp());
    for id in [SCENE, PREVIEW].into_iter().chain(surfaces.keys().copied()) {
        assert!(
            ws.pending_redraws
                .iter()
                .any(|cmd| matches!(cmd,HostCommand::Redraw(owner) if *owner==id))
        );
    }
    editor.frame(PREVIEW, &mut preview, [432, 400], Duration::ZERO)?;
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    assert_eq!(
        get_str(&preview.store, "editor.preview_status"),
        Some("Missing: stage")
    );
    assert!(labelled(&scene, "Alternate").is_ok());
    let plugin = editor
        .app
        .workspace
        .panels
        .id(plugins::asset_dependencies::KEY)
        .unwrap();
    for (id, ui) in &mut surfaces {
        editor.frame(*id, ui, [452, 840], Duration::ZERO)?;
    }
    let store = &surfaces[&plugin].store;
    assert!(
        store
            .get(store.find_path("dependencies.rows").unwrap())
            .unwrap()
            .as_list()
            .unwrap()
            .iter()
            .filter_map(UiValue::as_object)
            .any(|row| row["reference"].as_str() == Some("stage")
                && row["status"].as_str() == Some("Missing"))
    );
    Ok(())
}

#[test]
fn folds_are_local_to_instance_and_document_and_preview_clears_feedback() -> Result<()> {
    let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let [pin, follow] =
        [panels::PINNED, panels::ACTIVE].map(|key| editor.app.workspace.panels.id(key).unwrap());
    let ui = surfaces.get_mut(&follow).unwrap();
    let node = labelled(ui, "Rendering")?;
    click(&mut editor, follow, ui, node)?;
    editor.frame(follow, ui, [452, 840], Duration::from_millis(200))?;
    let expanded = |ui: &HostedSurface| {
        ui.tree
            .pseudo_state(labelled(ui, "Rendering").unwrap())
            .contains(PseudoState::OPEN)
    };
    assert!(!expanded(ui));
    assert!(expanded(&surfaces[&pin]));
    editor.app.preview.feedback(&mut preview, "Stale feedback");
    editor.frame(PREVIEW, &mut preview, [432, 400], Duration::ZERO)?;
    let stale = |ui: &HostedSurface| {
        ui.tree.node_ids().any(|n| {
            ui.tree.eligibility(n).is_painted()
                && ui
                    .tree
                    .text_content(n)
                    .is_some_and(|s| s.as_str() == "Stale feedback")
        })
    };
    assert!(stale(&preview));
    for doc in [2, 1] {
        editor.app.workspace.activate(&mut scene, DocumentId(doc))?;
        editor.frame(PREVIEW, &mut preview, [432, 400], Duration::ZERO)?;
        assert!(!stale(&preview));
        let ui = surfaces.get_mut(&follow).unwrap();
        editor.frame(follow, ui, [452, 840], Duration::from_millis(200))?;
        assert_eq!(expanded(ui), doc == 2);
    }
    Ok(())
}

fn filter_state(ui: &HostedSurface) -> bool {
    ui.store
        .get(ui.store.find_path("dependencies.filter").unwrap())
        .unwrap()
        .as_bool()
        .unwrap()
}

#[test]
fn disabled_plugin_command_cannot_execute_locally() -> Result<()> {
    use plugins::asset_dependencies::{KEY, registration};
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let mut collision = registration();
    collision.commands[0].id = "editor.outliner_eye";
    assert!(
        editor
            .app
            .workspace
            .panels
            .register_plugin(collision)
            .is_err()
    );
    let mut disabled = registration();
    disabled.commands[0].available = |_, _| fret_core::CommandAvailability::Disabled {
        reason: Some("Unavailable".into()),
    };
    editor.app.workspace.panels.register_plugin(disabled)?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let id = editor.app.workspace.panels.id(KEY).unwrap();
    let ui = surfaces.get_mut(&id).unwrap();
    shortcut(&mut editor, id, ui, "m")?;
    assert!(!filter_state(ui));
    keyed_click(&mut editor, id, ui, "missing-only")?;
    assert_eq!(
        editor.app.workspace.panels.instances[&id]
            .save()?
            .opaque_state(),
        [0]
    );
    Ok(())
}

#[test]
fn close_disable_reenable_live_plugin() -> Result<()> {
    use fret_core::behaviors::KeepLifecycle;
    use plugins::asset_dependencies::{KEY, TOGGLE};
    let (mut editor, mut scene, console, preview) = HeadlessEditor::new()?;
    plugins::register(&mut editor.app.workspace.panels)?;
    let surfaces = editor.open_panels(&mut scene, None)?;
    let id = editor.app.workspace.panels.id(KEY).unwrap();
    let action = scene.store.action_interner().lookup(TOGGLE).unwrap();
    let mut host = fret_host::AppHost::new(config("Editor", SIZE), scene)
        .with_tab(CONSOLE, console, KeepLifecycle::Keep)
        .with_tab(PREVIEW, preview, KeepLifecycle::Keep);
    for (id, ui) in surfaces {
        host = host.with_tab(id, ui, KeepLifecycle::Keep);
    }
    let (host, _) = editor
        .app
        .layout
        .as_mut()
        .unwrap()
        .install(host, &editor.app.workspace.panels)?;
    let mut session = host.into_session()?;
    session.prepare_show(editor.app.as_mut(), id)?;
    let before = session.snapshot_workspace()?;
    shortcut(&mut editor, id, session.surface_mut(id).unwrap(), "m")?;
    assert!(filter_state(session.surface_mut(id).unwrap()));
    for enabled in [false, true] {
        let scene = session.surface_mut(SCENE).unwrap();
        let app = &mut *editor.app;
        app.layout.as_mut().unwrap().toggle(
            &mut app.workspace,
            scene,
            &mut editor.text,
            &mut Vec::new(),
        )?;
        assert_ne!(app.workspace.studio.commands.context().surface, id);
        assert_eq!(scene.tree.commands().get(action).is_some(), enabled);
        assert_eq!(app.workspace.panels.id(KEY), Some(id));
        let ui = session.surface_mut(id).unwrap();
        editor.frame(id, ui, [452, 840], Duration::ZERO)?;
        if enabled {
            assert!(filter_state(ui));
        } else {
            assert!(
                get_str(&ui.store, "editor.panel_caption")
                    .unwrap()
                    .contains("Unavailable")
            );
            assert!(find(ui, "missing-only").is_err());
        }
        assert_eq!(session.snapshot_workspace()?, before);
    }
    let ui = session.surface_mut(id).unwrap();
    shortcut(&mut editor, id, ui, "m")?;
    assert!(!filter_state(ui));
    editor.app.on_surface_destroyed(id, ui);
    let scene = session.surface_mut(SCENE).unwrap();
    editor.frame(SCENE, scene, SIZE, Duration::ZERO)?;
    assert!(scene.tree.commands().get(action).is_none());
    assert_ne!(editor.app.workspace.studio.commands.context().surface, id);
    assert!(editor.app.workspace.panels.id(KEY).is_none());
    Ok(())
}

#[test]
fn plugin_rebind_retires_old_chords() -> Result<()> {
    use plugins::asset_dependencies::{KEY, KIND, TOGGLE, registration};
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    plugins::register(&mut editor.app.workspace.panels)?;
    let _surfaces = editor.open_panels(&mut scene, None)?;
    let id = editor.app.workspace.panels.id(KEY).unwrap();
    let action = scene.store.action_interner().lookup(TOGGLE).unwrap();
    for replacement in [Some("k"), None] {
        let app = &mut *editor.app;
        let layout = app.layout.as_mut().unwrap();
        layout.disable(&mut app.workspace, &mut scene, KIND)?;
        let mut plugin = registration();
        let cmd = &mut plugin.commands[0];
        cmd.available = |_, _| fret_core::CommandAvailability::Enabled;
        cmd.shortcut = replacement.map(|letter| {
            fret_core::KeyChord::single(fret_core::ShortcutStroke {
                primary: true,
                stroke: KeyStroke::logical(
                    KeyCode::Character(letter.into()),
                    Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                ),
            })
        });
        app.workspace.panels.register_plugin(plugin)?;
        let mut surfaces = layout.mount(&mut app.workspace, &mut scene, &mut editor.text)?;
        assert_eq!(surfaces[0].0, id);
        let ui = &mut surfaces[0].1;
        let ctx = scene
            .tree
            .capture_command_context(scene.root, fret_core::SeatId::PRIMARY, None)
            .unwrap();
        assert_eq!(
            scene
                .tree
                .effective_command_shortcut(action, &ctx)
                .is_some(),
            replacement.is_some()
        );
        let initial = filter_state(ui);
        shortcut(&mut editor, SCENE, &mut scene, "m")?;
        editor.frame(id, ui, [452, 840], Duration::ZERO)?;
        assert_eq!(filter_state(ui), initial);
        shortcut(&mut editor, SCENE, &mut scene, "k")?;
        editor.frame(id, ui, [452, 840], Duration::ZERO)?;
        assert_eq!(filter_state(ui), initial ^ replacement.is_some());
    }
    Ok(())
}

#[test]
fn plugin_restore_is_atomic() -> Result<()> {
    use fret_dockspace::PanelState;
    use plugins::asset_dependencies::{KEY, KIND, TOGGLE};
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let ws = &mut editor.app.workspace;
    plugins::register(&mut ws.panels)?;
    let mut layout = docking::DockWorkspace::open(None, &ws.panels)?;
    let key = ExternalKey::from(KEY);
    let item = layout.slots.item(&key).unwrap();
    let second = ExternalKey::from(panels::ACTIVE);
    let other = layout.slots.item(&second).unwrap();
    layout
        .slots
        .register(other, second.clone(), PanelState::new(KIND, 1, vec![1])?)?;
    layout
        .slots
        .register(item, key.clone(), PanelState::new(KIND, 1, vec![9])?)?;
    assert!(layout.mount(ws, &mut scene, &mut editor.text).is_err());
    assert!(ws.panels.instances.is_empty());
    assert!(
        scene
            .store
            .action_interner()
            .lookup(TOGGLE)
            .is_none_or(|id| scene.tree.commands().get(id).is_none())
    );
    layout
        .slots
        .register(item, key.clone(), PanelState::new(KIND, 1, vec![0])?)?;
    let mut surfaces = PanelSurfaces::from_iter(layout.mount(ws, &mut scene, &mut editor.text)?);
    let [a, b] = [KEY, panels::ACTIVE].map(|name| ws.panels.id(name).unwrap());
    assert_ne!(a, b);
    assert!(!filter_state(&surfaces[&a]) && filter_state(&surfaces[&b]));
    shortcut(&mut editor, b, surfaces.get_mut(&b).unwrap(), "m")?;
    assert!(!filter_state(&surfaces[&a]) && !filter_state(&surfaces[&b]));
    let future = PanelState::new(KIND, 2, vec![0, 255, 42])?;
    layout.slots.register(item, key.clone(), future.clone())?;
    let bytes = serde_json::to_vec(&layout.slots.snapshot(&layout.dock)?.into_archive())?;
    let (mut restored, mut scene, _, _) = HeadlessEditor::new()?;
    plugins::register(&mut restored.app.workspace.panels)?;
    let _surfaces = restored.open_panels(&mut scene, Some(&bytes))?;
    let registry = &restored.app.workspace.panels;
    let panel = &registry.instances[&registry.id(KEY).unwrap()];
    assert!(matches!(panel.content, panels::Content::Placeholder(_)));
    assert_eq!(panel.save()?, future);
    assert!(docking::DockWorkspace::open(Some(&bytes[..bytes.len() - 1]), registry).is_err());
    Ok(())
}

#[test]
fn archive_preserves_migration_metadata() -> Result<()> {
    use fret_dockspace::PanelState;
    use plugins::asset_dependencies::{KEY, KIND, registration};
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let ws = &mut editor.app.workspace;
    let mut plugin = registration();
    plugin.factory = |_| panic!("Disabled plugin factory invoked");
    ws.panels.register_plugin(plugin)?;
    let initial = docking::DockWorkspace::open(None, &ws.panels)?;
    let saved = initial.dock.save_document(&initial.keys, Some(37))?;
    let pair = serde_json::to_vec(&(&saved, serde_json::json!({})))?;
    let mut layout = docking::DockWorkspace::open(Some(&pair), &ws.panels)?;
    for (key, kind) in [
        (KEY, KIND),
        (panels::PINNED, "Inspector"),
        (panels::ACTIVE, "Inspector"),
    ] {
        let item = layout.slots.item(&ExternalKey::from(key)).unwrap();
        assert_eq!(layout.slots.state(item).unwrap().kind(), kind);
    }
    let key = ExternalKey::from(panels::PINNED);
    let item = layout.slots.item(&key).unwrap();
    let state = PanelState::new("Inspector", 8, vec![0xff, 7, 0])?;
    layout.slots.register(item, key.clone(), state.clone())?;
    layout.disable(ws, &mut scene, KIND)?;
    let _surfaces = layout.mount(ws, &mut scene, &mut editor.text)?;
    assert!(matches!(
        ws.panels.instances[&ws.panels.id(KEY).unwrap()].content,
        panels::Content::Placeholder(_)
    ));
    assert_eq!(
        ws.panels.instances[&ws.panels.id(panels::PINNED).unwrap()].save()?,
        state
    );
    let raw = layout
        .dock
        .save_document(&layout.keys, None)?
        .to_json_bytes()?;
    let bytes = layout.save_committed(&raw, &ws.panels)?;
    let restored = docking::DockWorkspace::open(Some(&bytes), &ws.panels)?;
    assert_eq!(
        restored
            .slots
            .snapshot(&restored.dock)?
            .into_archive()
            .layout()
            .app_version,
        Some(37)
    );
    assert_eq!(
        restored.slots.state(restored.slots.item(&key).unwrap()),
        Some(&state)
    );
    Ok(())
}

#[test]
fn dependencies_theme_keyboard_geometry_matrix() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    plugins::register(&mut editor.app.workspace.panels)?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let id = editor
        .app
        .workspace
        .panels
        .id(plugins::asset_dependencies::KEY)
        .unwrap();
    let ui = surfaces.get_mut(&id).unwrap();
    for (width, scale, rtl, theme) in [
        (504, 1., false, "dark"),
        (240, 1., true, "light"),
        (240, 2., false, "high_contrast"),
        (260, 2., true, "high_contrast"),
    ] {
        editor.app.theme = theme;
        ui.store.set_localizer(if rtl {
            Some(Box::new(PseudoLocalizer::new(
                EnglishWorkbench,
                Direction::Rtl,
            )))
        } else {
            None
        });
        editor.scaled_frame(id, ui, [width, 1050], scale, 1.)?;
        assert_eq!(ui.tree.root_direction() == Direction::Rtl, rtl);
        let rect = |text: &str| {
            let node = ui
                .tree
                .node_ids()
                .find(|&n| {
                    ui.tree.eligibility(n).is_painted()
                        && ui.tree.text_content(n).is_some_and(|s| s.as_str() == text)
                })
                .unwrap_or_else(|| panic!("Missing {text}"));
            let r = ui.tree.visual_bounds(node).unwrap();
            assert!(
                r.x >= -0.01
                    && r.x + r.width <= width as f32 + 0.01
                    && r.height >= 12. * scale
                    && r.y >= 0.
                    && r.y + r.height <= 1050.,
                "{text} {r:?} at {width} / {scale}"
            );
            r
        };
        let toggle = ui.tree.visual_bounds(find(ui, "missing-only")?).unwrap();
        assert!(toggle.x >= 0. && toggle.x + toggle.width <= width as f32 && toggle.width >= 24.);
        assert!(rect("Missing only").intersection(toggle).is_none());
        for (slot, status) in [
            ("Environment", "Resolved"),
            ("Guide camera", "Missing"),
            ("Calibration map", "Incompatible"),
        ] {
            let badge = rect(status);
            assert!(badge.width > status.len() as f32 * 4. * scale);
            assert!(rect(slot).intersection(badge).is_none());
        }
        assert!(rect("guide-camera").intersection(rect("Missing")).is_none());
    }
    key(&mut editor, id, ui, KeyCode::Tab, Default::default())?;
    assert_eq!(ui.tree.focused(), Some(find(ui, "missing-only")?));
    for (code, state) in [(KeyCode::Space, true), (KeyCode::Enter, false)] {
        key(&mut editor, id, ui, code, Default::default())?;
        assert_eq!(filter_state(ui), state);
    }
    shortcut(&mut editor, id, ui, "m")?;
    assert!(filter_state(ui));
    let rows = ui
        .store
        .get(ui.store.find_path("dependencies.rows").unwrap())
        .unwrap()
        .as_list()
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].as_object().unwrap()["status"].as_str(),
        Some("Missing")
    );
    Ok(())
}

#[test]
fn inspector_archive_restores_pin_and_autosaves_unpin_without_retargeting() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    editor
        .app
        .workspace
        .set_selection(&mut scene, vec![TargetId(3)])?;
    editor.open_panels(&mut scene, None)?;
    let saved = archive(&editor)?;
    for deleted in [false, true] {
        let (mut restored, mut scene, _, _) = HeadlessEditor::new()?;
        if deleted {
            restored.app.workspace.document.delete(&[3])?;
        }
        let mut surfaces = restored.open_panels(&mut scene, Some(&saved))?;
        let ws = &mut restored.app.workspace;
        let pin = ws.panels.id(panels::PINNED).unwrap();
        let panel = ws.panels.instances.get_mut(&pin).unwrap();
        assert_eq!(
            panel.binding,
            panels::DocumentBinding::Pinned(DocumentId(1))
        );
        assert_eq!(panel.save()?.state_version(), 2);
        if deleted {
            assert_eq!(panel.status, panels::Status::TargetDeleted);
            assert!(panel.inspector().unwrap().targets().is_empty());
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("workspace.json");
            std::fs::write(&path, &saved)?;
            let durable = restored.app.layout.as_ref().unwrap().dock.durable_version();
            restored.app.enable_autosave(path.clone(), durable);
            assert!(!restored.app.wants_workspace_snapshot(durable));
            keyed_click(
                &mut restored,
                pin,
                surfaces.get_mut(&pin).unwrap(),
                "panel-unpin",
            )?;
            let layout = restored.app.layout.as_ref().unwrap();
            assert_eq!(layout.dock.durable_version(), durable);
            let json = layout
                .dock
                .save_document(&layout.keys, None)?
                .to_json_bytes()?;
            assert!(restored.app.wants_workspace_snapshot(durable));
            restored.app.workspace_snapshot(json);
            assert!(!restored.app.wants_workspace_snapshot(durable));
            let next = std::fs::read(path)?;
            assert_eq!(next, archive(&restored)?);
            let (mut reopened, mut scene, _, _) = HeadlessEditor::new()?;
            reopened.open_panels(&mut scene, Some(&next))?;
            let layout = reopened.app.layout.as_ref().unwrap();
            let item = layout
                .slots
                .item(&ExternalKey::from(panels::PINNED))
                .unwrap();
            let state = layout.slots.state(item).unwrap();
            assert_eq!(state.state_version(), 2);
            assert_eq!(state.opaque_state(), [0]);
            let panels = &mut reopened.app.workspace.panels;
            let id = panels.id(panels::PINNED).unwrap();
            assert_eq!(
                panels.instances[&id].binding,
                panels::DocumentBinding::FollowActive
            );
            assert_eq!(
                panels
                    .instances
                    .get_mut(&id)
                    .unwrap()
                    .inspector()
                    .unwrap()
                    .targets(),
                [TargetId(0)]
            );
        } else {
            assert_eq!(panel.inspector().unwrap().targets(), [TargetId(3)]);
        }
    }
    Ok(())
}

#[test]
fn temporary_leaf_keeps_expansion_through_switch_and_undo() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let branch = RowKey::Uint(8);
    for _ in 0..2 {
        let trigger = editor
            .app
            .workspace
            .hierarchy
            .row_part(&branch, "trigger")
            .unwrap();
        click(&mut editor, SCENE, &mut scene, trigger)?;
    }
    let ws = &mut editor.app.workspace;
    assert!(
        ws.hierarchy
            .view()
            .row(&branch.focus_key())
            .unwrap()
            .expanded()
    );
    assert!(ws.document.delete(&[9])?);
    ws.sync_document(&mut scene)?;
    ws.activate(&mut scene, DocumentId(2))?;
    ws.activate(&mut scene, DocumentId(1))?;
    assert!(ws.replay(&mut scene, super::super::HistoryDirection::Undo)?);
    assert!(
        ws.hierarchy
            .view()
            .row(&branch.focus_key())
            .unwrap()
            .expanded()
    );
    assert!(
        ws.hierarchy
            .view()
            .row(&RowKey::Uint(9).focus_key())
            .is_some()
    );
    Ok(())
}

#[test]
fn startup_shortcuts_report_different_actions_even_with_the_same_label() -> Result<()> {
    use super::super::studio::startup_conflicts;
    let (_, mut scene, _, _) = HeadlessEditor::new()?;
    let catalog = |ui: &HostedSurface| {
        fret_core::ShortcutCatalog::from_sources(
            ui.tree.shortcut_platform(),
            ui.tree.keymap(),
            ui.tree.commands(),
        )
    };
    let initial = catalog(&scene);
    assert_eq!(startup_conflicts(&initial).count(), 0);
    let mut binding = initial
        .entries()
        .iter()
        .find(|entry| entry.label() == "Undo" && entry.binding().is_some())
        .unwrap()
        .binding()
        .unwrap()
        .clone();
    binding.action = scene
        .store
        .action_interner_mut()
        .intern("test.another_undo");
    scene
        .tree
        .commands_mut()
        .register(fret_core::CommandDescriptor::new(binding.action, "Undo"));
    scene.tree.keymap_mut().bind(binding);
    assert!(startup_conflicts(&catalog(&scene)).next().is_some());
    Ok(())
}

#[test]
fn empty_follow_active_retires_the_old_checkbox_without_writing_root() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    editor
        .app
        .workspace
        .set_selection(&mut scene, vec![TargetId(3), TargetId(4)])?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let id = editor.app.workspace.panels.id(panels::ACTIVE).unwrap();
    let ui = surfaces.get_mut(&id).unwrap();
    let checkbox = field(ui, "Visible", "boolean-field")?;
    let pos = center(ui, ui.tree.children(checkbox)[0]);
    point(
        &mut editor,
        id,
        ui,
        PointerPhase::Down(PointerButton::Primary),
        pos,
    )?;
    editor.app.workspace.document.delete(&[3, 4])?;
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    for phase in [
        PointerPhase::Up(PointerButton::Primary),
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        point(&mut editor, id, ui, phase, pos)?;
    }
    let ws = &mut editor.app.workspace;
    let panel = ws.panels.instances.get_mut(&id).unwrap();
    assert_eq!(panel.status, panels::Status::NoSelection);
    assert!(panel.inspector().unwrap().targets().is_empty());
    assert!(ws.document.targets.objects[0].visible);
    assert_eq!(ws.document.history.undo_len(), 1);
    Ok(())
}

#[test]
fn workspace_autosave_marks_only_successful_snapshots_clean() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    editor.open_panels(&mut scene, None)?;
    let layout = editor.app.layout.as_mut().unwrap();
    let saved = layout.dock.durable_version();
    let json = layout
        .dock
        .save_document(&layout.keys, None)?
        .to_json_bytes()?;
    let dir = tempfile::tempdir()?;
    editor
        .app
        .enable_autosave(dir.path().join("missing").join("workspace.json"), saved);
    assert!(!editor.app.wants_workspace_snapshot(saved));
    editor.app.workspace.panels.mark_archive_changed();
    assert!(editor.app.wants_workspace_snapshot(saved + 1));
    editor.app.workspace_snapshot(json.clone());
    // Even with the original dock version, the panel change must still be dirty.
    assert!(editor.app.wants_workspace_snapshot(saved));
    assert!(editor.app.wants_workspace_snapshot(saved + 1));
    editor.app.archive_path = dir.path().join("workspace.json");
    editor.app.workspace_snapshot(json);
    assert!(!editor.app.wants_workspace_snapshot(saved + 1));
    assert_eq!(std::fs::read(&editor.app.archive_path)?, archive(&editor)?);
    Ok(())
}
