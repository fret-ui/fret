use super::*;
use capture::Scene;
use fret_core::{KeyCode, KeyStroke, Modifiers};

impl Scene {
    fn press(&mut self, key: KeyCode, modifiers: Modifiers) -> Result<()> {
        let stroke = KeyStroke::logical(key, modifiers);
        self.event(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        })?;
        self.event(InputEvent::KeyUp { stroke })?;
        self.settle()
    }

    fn layers(&self) -> usize {
        self.ui.tree.surface_layers(self.ui.root).count()
    }

    fn value(&self, path: &str) -> &UiValue {
        get(&self.ui.store, path)
    }
}

#[test]
fn guarded_history_preserves_or_discards_draft() -> Result<()> {
    let mut s = Scene::new()?;
    s.click("Settings")?;
    assert_eq!(*s.app.routes.view().route(), Page::Settings);
    s.click("notifications")?;
    assert_eq!(s.value("settings.notifications"), &false.into());
    s.click("back")?;
    assert!(s.app.routes.view().pending());
    assert_eq!(*s.app.routes.view().route(), Page::Settings);
    assert_eq!(s.layers(), 1);
    s.click("stay")?;
    assert!(!s.app.routes.view().pending());
    assert_eq!(*s.app.routes.view().route(), Page::Settings);
    assert_eq!(s.value("settings.notifications"), &false.into());
    s.click("back")?;
    s.click("discard")?;
    assert_eq!(*s.app.routes.view().route(), Page::Tasks);
    assert!(s.app.routes.view().can_forward());
    s.click("forward")?;
    assert_eq!(*s.app.routes.view().route(), Page::Settings);
    assert_eq!(s.value("settings.notifications"), &true.into());
    s.click("Analytics")?;
    assert_eq!(*s.app.routes.view().route(), Page::Analytics);
    s.click("drill")?;
    assert_eq!(s.value("tasks.team"), &2u64.into());
    assert_eq!(*s.app.routes.view().route(), Page::Tasks);
    Ok(())
}

#[test]
fn nested_escape_closes_assignee_before_editor() -> Result<()> {
    let mut s = Scene::new()?;
    s.click("edit")?;
    assert_eq!(s.layers(), 1);
    let trigger =
        s.ui.tree
            .find_by_key(s.node("assignee")?, "select_trigger")
            .ok_or("assignee trigger")?;
    s.click_node(trigger)?;
    assert_eq!(s.layers(), 2);
    let popup =
        s.ui.tree
            .find_by_key(s.node("assignee")?, "select_options")
            .unwrap();
    let popup_height = s.ui.tree.visual_bounds(popup).unwrap().height;
    assert!(
        popup_height >= 160.0,
        "expected all 6 assignee options to render uncollapsed, got height={popup_height}"
    );
    s.press(KeyCode::Escape, Default::default())?;
    assert_eq!(s.layers(), 1);
    assert_eq!(s.value("edit.open"), &true.into());
    s.press(KeyCode::Escape, Default::default())?;
    assert_eq!(s.layers(), 0);
    assert_eq!(s.value("edit.open"), &false.into());
    Ok(())
}

#[test]
fn scroll_and_filter_keep_stable_row_keys() -> Result<()> {
    let mut s = Scene::new()?;
    let list = s.node("task-list")?;
    assert_eq!(s.app.tasks.ids.len(), 1000);
    assert!(s.ui.tree.children(list).len() < 32);
    assert!(s.ui.tree.set_scroll_offset(list, [0., f32::MAX]));
    s.settle()?;
    let snapshot = s
        .app
        .mount
        .virtual_viewport_snapshot(list)
        .ok_or("missing adapter")?;
    assert_eq!(snapshot.visible().end, 1000);
    let last = *s.ui.tree.children(list).last().unwrap();
    s.click_node(last)?;
    assert_eq!(s.value("tasks.selected"), &1000u64.into());
    s.click("Platform")?;
    assert!(s.app.tasks.ids.len() < 1000);
    assert_eq!(s.ui.tree.scroll_offset(list)[1], 0.);
    s.click("search_input")?;
    s.event(InputEvent::TextCommit("ORB-1200".into()))?;
    s.settle()?;
    assert_eq!(&*s.app.tasks.ids, &[1]);
    s.event(InputEvent::TextCommit("X".into()))?;
    s.settle()?;
    assert!(s.app.tasks.ids.is_empty());
    s.click("search_clear")?;
    assert!(!s.app.tasks.ids.is_empty());
    Ok(())
}

#[test]
fn palette_shortcut_subpages_fuzzy_fallback_and_direction() -> Result<()> {
    let mut s = Scene::new()?;
    s.press(
        KeyCode::Character("k".into()),
        Modifiers {
            ctrl: !cfg!(target_os = "macos"),
            meta: cfg!(target_os = "macos"),
            ..Default::default()
        },
    )?;
    assert_eq!(s.layers(), 1);
    // Fuzzy keyword search matches "Change theme" (has_submenu) and pushes the "Theme" sub-page.
    s.event(InputEvent::TextCommit("appearance".into()))?;
    s.settle()?;
    s.press(KeyCode::Enter, Default::default())?;
    assert_eq!(s.layers(), 1);
    assert_eq!(s.app.command_pages, vec!["Theme"]);

    // Empty Backspace pops back to root without dismissing the modal.
    s.press(KeyCode::Backspace, Default::default())?;
    assert_eq!(s.layers(), 1);
    assert!(s.app.command_pages.is_empty());

    // Push "Theme" again, then pop via Escape without closing, then re-enter and select High contrast.
    s.event(InputEvent::TextCommit("theme".into()))?;
    s.settle()?;
    s.press(KeyCode::Enter, Default::default())?;
    assert_eq!(s.app.command_pages, vec!["Theme"]);
    s.press(KeyCode::Escape, Default::default())?;
    assert_eq!(s.layers(), 1);
    assert!(s.app.command_pages.is_empty());

    s.event(InputEvent::TextCommit("theme".into()))?;
    s.settle()?;
    s.press(KeyCode::Enter, Default::default())?;
    s.event(InputEvent::TextCommit("contrast".into()))?;
    s.settle()?;
    s.press(KeyCode::Enter, Default::default())?;
    assert_eq!(s.value("view.palette"), &2i64.into());
    assert_eq!(s.layers(), 0);

    // Unmatched query keeps the always_visible fallback row and applies it to task search.
    s.click("command_palette_trigger")?;
    s.event(InputEvent::TextCommit("ORB-1200".into()))?;
    s.settle()?;
    s.press(KeyCode::Enter, Default::default())?;
    assert_eq!(s.layers(), 0);
    assert_eq!(&*s.app.tasks.ids, &[1]);
    s.click("search_clear")?;

    let x = s.ui.tree.visual_bounds(s.node("Tasks")?).unwrap().x;
    s.click("command_palette_trigger")?;
    s.event(InputEvent::TextCommit("rtl".into()))?;
    s.settle()?;
    s.press(KeyCode::Enter, Default::default())?;
    assert_eq!(s.value("view.rtl"), &true.into());
    assert!(s.ui.tree.visual_bounds(s.node("Tasks")?).unwrap().x > x);
    s.click("theme")?;
    assert_eq!(s.value("view.palette"), &0i64.into());
    Ok(())
}

#[test]
fn dirty_sidebar_navigation_and_save() -> Result<()> {
    let mut s = Scene::new()?;
    s.click("Settings")?;
    let input =
        s.ui.tree
            .find_by_key(s.node("workspace")?, "input")
            .ok_or("workspace input")?;
    s.click_node(input)?;
    s.event(InputEvent::TextCommit("X".into()))?;
    s.settle()?;
    assert_eq!(s.value("settings.dirty"), &true.into());
    s.click("Design")?;
    assert!(s.app.routes.view().pending());
    s.press(KeyCode::Escape, Default::default())?;
    assert!(!s.app.routes.view().pending());
    assert_eq!(s.value("tasks.team"), &1u64.into());
    s.click("save-settings")?;
    assert_eq!(s.value("settings.dirty"), &false.into());
    assert!(
        s.value("settings.workspace")
            .as_str()
            .unwrap()
            .contains('X')
    );
    s.click("Design")?;
    assert_eq!(s.value("tasks.team"), &4u64.into());
    assert_eq!(*s.app.routes.view().route(), Page::Tasks);
    Ok(())
}

impl Scene {
    fn choose_last(&mut self, key: &str) -> Result<()> {
        let trigger = self
            .ui
            .tree
            .find_by_key(self.node(key)?, "select_trigger")
            .ok_or("select trigger")?;
        self.click_node(trigger)?;
        self.press(KeyCode::End, Default::default())?;
        self.press(KeyCode::Enter, Default::default())
    }
}

#[test]
fn filters_and_reassignment_use_controlled_values() -> Result<()> {
    let mut s = Scene::new()?;
    s.choose_last("team")?;
    assert_eq!(s.value("tasks.team"), &4u64.into());
    s.choose_last("priority")?;
    assert_eq!(s.value("tasks.priority"), &4u64.into());
    let rows = s.app.tasks.ids.len();
    let first = s.ui.tree.find_by_key(s.node("tabs_list")?, "tab").unwrap();
    s.click_node(first)?;
    s.press(KeyCode::End, Default::default())?;
    s.press(KeyCode::Enter, Default::default())?;
    assert_eq!(s.value("tasks.status"), &4u64.into());
    assert!((1..rows).contains(&s.app.tasks.ids.len()));
    s.click("edit")?;
    s.choose_last("assignee")?;
    assert_eq!(s.value("edit.assignee"), &6u64.into());
    s.click("dialog_confirm")?;
    assert_eq!(s.layers(), 0);
    s.click("edit")?;
    assert_eq!(s.value("edit.assignee"), &6u64.into());
    Ok(())
}

#[test]
fn palette_navigation_respects_channel_draft() -> Result<()> {
    let mut s = Scene::new()?;
    s.click("Settings")?;
    s.choose_last("channel")?;
    assert_eq!(s.value("settings.channel"), &3u64.into());
    s.click("command_palette_trigger")?;
    s.event(InputEvent::TextCommit("analytics".into()))?;
    s.settle()?;
    s.press(KeyCode::Enter, Default::default())?;
    assert!(s.app.routes.view().pending());
    assert_eq!(s.layers(), 1);
    s.click("discard")?;
    assert_eq!(*s.app.routes.view().route(), Page::Analytics);
    assert_eq!(s.value("settings.channel"), &1u64.into());
    assert_eq!(s.layers(), 0);
    s.click("command_palette_trigger")?;
    s.event(InputEvent::TextCommit("edit".into()))?;
    s.settle()?;
    s.press(KeyCode::Enter, Default::default())?;
    assert_eq!(s.value("edit.open"), &true.into());
    assert_eq!(s.layers(), 1);
    Ok(())
}

#[test]
fn canonical_source_and_clean_diagnostics() -> Result<()> {
    let source = SOURCE.replace("\r\n", "\n");
    assert_eq!(fret_compiler::format_source(&source)?, source);
    let mut files = Vec::new();
    for name in ["fret-ui-app", "fret-ui-icons"] {
        package::read_package(
            &package::registries_dir().join(name),
            &format!("registries/{name}"),
            &mut files,
        )?;
    }
    let mut fs = fret_compiler::MemoryPackageFs::new();
    for (path, bytes) in files {
        fs.insert_bytes(path, bytes);
    }
    fs.insert_text(
        "dashboard/fret.toml",
        r#"[package]
name = "dashboard"
version = "1.0.0"
role = "app"
entry = "src/dashboard.fret"
[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"@fret_ui/icons" = { path = "../registries/fret-ui-icons" }
[lints]
no_raw_color = "deny"
no_raw_radius = "deny"
"#,
    );
    fs.insert_text("dashboard/src/dashboard.fret", SOURCE);
    let output = fret_compiler::compile_package(&fs, "dashboard", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    assert!(output.fretb.is_some());
    Ok(())
}
