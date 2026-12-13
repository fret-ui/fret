#[test]
fn app_static_tab_panel_has_a_visible_keyboard_focus_stroke() {
    for theme in ["light", "dark", "high-contrast"] {
        let mut ui = mount(
            "app",
            theme,
            &["tabs"],
            r#"
Tabs(
    items: [{ id: 1u64, label: "Summary", content: "Static tab content" }],
    selected: 1u64,
    w: 280px,
)
"#,
            DataStore::new(),
        );
        settle(&mut ui);
        let panel = only(&ui, Finder::Role(SemanticsRole::TabPanel));
        let tab = only(&ui, Finder::Role(SemanticsRole::Tab));
        let rect = visual(&ui, panel);
        let sample = [
            (SCALE * (rect.x + 1.0)) as u32,
            (SCALE * center(rect)[1]) as u32,
        ];
        let mut cpu = CpuGoldenRenderer::default();
        let rest = cpu.capture(&ui).unwrap().image;
        crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(tab), "{theme}");
        crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(panel), "{theme}");
        settle(&mut ui);
        let focused = cpu.capture(&ui).unwrap().image;
        assert_ne!(
            rest.pixel(sample[0], sample[1]),
            focused.pixel(sample[0], sample[1]),
            "{theme}"
        );
        cpu_preview::write(&ui, &format!("app-tabs-focus-{theme}"));
    }
}

#[test]
fn registered_disabled_commands_keep_disabled_ink_and_cursor_while_hovered() {
    for (registry, body) in [
        ("app", "CommandPalette(open <=> overlay_open)"),
        (
            "studio",
            r#"CommandPalette(open <=> overlay_open, query: "")"#,
        ),
    ] {
        let mut store = DataStore::new();
        let open = store.path("open");
        assert!(store.set(open, false.into()));
        let command = store.action_interner_mut().intern("test.unavailable");
        let mut ui = mount_with_declarations(
            registry,
            "light",
            &["command_palette"],
            r#"extern overlay_open: Bool = "open""#,
            body,
            store,
        );
        ui.tree.commands_mut().register(
            CommandDescriptor::new(command, "Unavailable command").with_enablement(|_, _, _| false),
        );
        assert!(ui.store.set(open, true.into()));
        settle(&mut ui);
        let finder = Finder::Role(SemanticsRole::Option).and(Finder::Label("Unavailable command"));
        let row = only(&ui, finder);
        let ink = registry_palette(registry, "light")("$text.disabled");
        assert!(
            ui.tree
                .semantic_flags(row)
                .contains(SemanticsFlags::DISABLED)
        );
        assert!(!ui.tree.pseudo_state(row).contains(PseudoState::DISABLED));
        assert_eq!(ui.tree.state_attr(row, "data-disabled"), Some("true"));
        let style = ui.tree.style(row).unwrap();
        assert_eq!(style.text_color, ink);
        assert_eq!(style.background.a, 0.0);
        if registry == "app" {
            let [label, shortcut] = ui.tree.children(row) else {
                panic!("expected a label and shortcut on the App result");
            };
            for child in [*label, *shortcut] {
                assert_eq!(ui.tree.state_attr(child, "data-disabled"), Some("true"));
                assert_eq!(ui.tree.style(child).unwrap().text_color, ink);
            }
        }

        let point = center(visual(&ui, row));
        ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));
        settle(&mut ui);
        assert_eq!(ui.tree.cursor_icon(PointerId::Mouse), CursorIcon::Default);
        assert_eq!(ui.tree.style(row).unwrap().background.a, 0.0);
        ui.dispatch(
            PointerPhase::Down(fret_core::PointerButton::Primary).at(PointerId::Mouse, point),
        );
        settle(&mut ui);
        assert_eq!(ui.tree.style(row).unwrap().background.a, 0.0);
        ui.dispatch(
            PointerPhase::Up(fret_core::PointerButton::Primary).at(PointerId::Mouse, point),
        );
        assert!(ui.take_output().actions.is_empty());
    }
}
