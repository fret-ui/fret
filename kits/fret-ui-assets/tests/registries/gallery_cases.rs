use fret_core::{KeyCode, NodeId, PseudoState, semantics::SemanticsRole};
use fret_grid::GridMounts;
use fret_syntax::ast::{self, AstNode};
use fret_table::Tables;
use fret_test::Finder;

use crate::{
    catalog::{all_components_are_live, assert_registry_token_values, live_component_sources},
    craft_harness::key_down as key,
    fixtures::{keyed, mounted_path},
    outliner::outliner,
    palette::registry_palette,
    visual_qa,
};

#[test]
fn studio_gallery_monospace_label_paints_fira_mono_for_both_generics() {
    let mut pack = RegistryFixture::read("studio");
    let palette = "themes/dark.fret";
    let source = std::str::from_utf8(&pack.assets[palette].0)
        .unwrap()
        .to_owned();
    for family in ["ui-monospace", "monospace"] {
        let fallback = "JetBrains Mono, ui-monospace, monospace";
        assert!(source.contains(fallback));
        pack.replace(palette, source.replace(fallback, family));
        let tester = mount_gallery(studio_workspace(&mut pack, "dark"), STUDIO_SIZE, false);
        let kicker = keyed(&tester, "gallery_kicker");
        let bounds = tester.tree.visual_bounds(kicker).unwrap();
        let glyphs = visual_qa::text_glyphs(&tester)
            .filter(|(_, glyph)| bounds.contains(glyph.x, glyph.y))
            .collect::<Vec<_>>();
        assert_eq!(glyphs.len(), "FRET / STUDIO".len(), "{family}");
        for (_, glyph) in glyphs {
            let font = tester.glyph_font(glyph.key.font_id).unwrap();
            assert!(
                font.face.data.as_ref() == MONO,
                "{family} did not paint Fira Mono"
            );
        }
    }
}

#[track_caller]
pub(super) fn gallery_section(tester: &FretTester) -> fret_data::PathId {
    gallery_section_with_label(tester, "Gallery section")
}

#[track_caller]
pub(super) fn gallery_section_with_label(tester: &FretTester, label: &str) -> fret_data::PathId {
    let [group] = Finder::Label(label)
        .and(Finder::Role(SemanticsRole::RadioGroup))
        .find(&tester.snapshot())
        .try_into()
        .expect("one Gallery section selector");
    tester
        .mounted()
        .unwrap()
        .write_binding(group, "value")
        .expect("Gallery section binding")
        .path()
}

#[test]
fn app_gallery_overlay_triggers_wrap_before_alert() {
    use crate::craft_harness::{capture_fixture, only, required_bounds, required_text};

    let mut pack = RegistryFixture::read("app");
    for (theme, size, rtl) in [
        ("dark", [1220, 860], false),
        ("light", [960, 720], false),
        ("light", [720, 860], true),
    ] {
        let mut ui = mount_gallery(revision(&mut pack, theme, size, false), size, rtl);
        let section = gallery_section(&ui);
        assert!(ui.store.commit_local_value(section, 2u64.into()).is_some());
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(200)).unwrap();
        capture_fixture(&mut ui, &format!("overlay-lab-{theme}-{}.png", size[0]));

        let title = required_text(&ui, "Local preview");
        let alert = std::iter::successors(ui.tree.parent(title), |&node| ui.tree.parent(node))
            .find(|&node| {
                ui.tree
                    .semantic_node(node)
                    .is_some_and(|semantics| semantics.role == SemanticsRole::Status)
            })
            .expect("Local preview alert");
        let alert = required_bounds(&ui, alert);
        let labels = [
            "Draft details",
            "Preview help",
            "Actions",
            "Sheet",
            "Drawer",
            "Profile",
        ];
        let triggers = labels.map(|label| {
            let node = if matches!(label, "Preview help" | "Profile") {
                ui.tree
                    .parent(required_text(&ui, label))
                    .expect("hover trigger")
            } else {
                only(
                    &ui,
                    Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
                )
            };
            required_bounds(&ui, node)
        });
        for (index, (label, trigger)) in labels.into_iter().zip(triggers).enumerate() {
            assert!(
                trigger.y + trigger.height <= alert.y,
                "{theme}/{size:?}/{label}: {trigger:?} overlaps the alert {alert:?}"
            );
            assert!(
                triggers[..index]
                    .iter()
                    .all(|other| trigger.intersection(*other).is_none())
            );
        }
        if size[0] == 720 {
            assert!(triggers.iter().any(|rect| rect.y > triggers[0].y));
        }
    }
}

pub(super) fn studio_workspace(pack: &mut RegistryFixture, theme: &str) -> UiBlueprint {
    let [width, height] = STUDIO_SIZE;
    let initial = match theme {
        "light" => "Light",
        "dark" => "Dark",
        "high-contrast" => "HighContrast",
        _ => panic!("unknown Studio palette {theme}"),
    };
    pack.replace(
        "workspace.fret",
        format!(
            r#"@fret(1)
import {{ Gallery }} from "@fret_ui/stories/studio/workspace.fret"
import {{ StudioTokens, studio_dark, studio_light, studio_high_contrast }} from "@fret_ui/studio"

enum Palette {{ Dark, Light, HighContrast }}

export component Fixture() {{
    state palette: Palette = .{initial}
    stack(key: "viewport", w: {width}px, h: {height}px, bg: $StudioTokens.surface.base)
        @theme(apply: palette == .Light ? studio_light :
                     palette == .HighContrast ? studio_high_contrast : studio_dark) {{
        Gallery()
    }}
}}
"#,
        ),
    );
    pack.load("workspace.fret")
}

#[test]
fn registries_preserve_live_nodes_and_focus_on_reload() {
    for (kind, size) in [("app", APP_SIZE), ("studio", STUDIO_SIZE)] {
        let mut pack = RegistryFixture::read(kind);
        let extra = if kind == "app" {
            r#"
frame &reload_scroll(key: "reload_scroll", inset_end: 16px, offset_block: 16px, anchor: .bottom_start) {
    ScrollArea(visibility: .always, w: 160px, h: 72px) {
        frame &reload_scroll_content(w: 160px, h: 220px)
    }
}
"#
        } else {
            ""
        };
        let blueprint = revision_with_content(&mut pack, "light", size, false, extra);
        let mut tester = prepare_gallery(
            blueprint.clone(),
            size,
            false,
            MountOptions::default().with(|options| options.track_changes = true),
        );
        let mut tables = Tables::default();
        let mut grids = GridMounts::default();
        if kind == "app" {
            let section = gallery_section(&tester);
            assert!(
                tester
                    .store
                    .commit_local_value(section, 3u64.into())
                    .is_some()
            );
        }
        tester
            .pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
                tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
                assert!(
                    grids
                        .apply_delta(tree, store, Some(mount), delta, |_, _| {})
                        .is_empty()
                );
            })
            .unwrap();
        check_registry_semantics(&tester);
        if kind == "studio" {
            let mut sources = live_component_sources(&pack, &tester, &blueprint);
            let graph = Finder::Role(SemanticsRole::Tab)
                .and(Finder::Label("Material graph, unsaved changes"));
            tester.click(&graph, true).unwrap();
            tester.pump(Duration::ZERO).unwrap();
            sources.extend(live_component_sources(&pack, &tester, &blueprint));
            let viewport = Finder::Role(SemanticsRole::Tab).and(Finder::Label("Viewport"));
            tester.click(&viewport, true).unwrap();
            tester.pump(Duration::ZERO).unwrap();

            let gallery = std::str::from_utf8(&pack.assets["gallery.fret"].0).unwrap();
            let gallery = ast::Module::cast(fret_syntax::parse(gallery).root()).unwrap();
            let imports: Vec<_> = gallery
                .imports()
                .filter_map(|import| import.source())
                .map(|path| {
                    path.text()
                        .trim_matches('"')
                        .trim_start_matches("./")
                        .to_owned()
                })
                .collect();
            all_components_are_live(imports.iter().map(String::as_str), &sources);
            assert_registry_token_values("studio");
        }
        let root = keyed(&tester, "viewport");
        let scroll_port = (kind == "app").then(|| {
            let viewport = reload_scroll_viewport(&tester);
            assert_eq!(tester.tree.bounds(viewport).unwrap().height, 72.0);
            assert!(tester.tree.set_scroll_offset(viewport, [0.0, 48.0]));
            viewport
        });
        if kind == "app" {
            assert!(tables.get(keyed(&tester, "data_table_viewport")).is_some());
        }
        let grid = if kind == "app" {
            "data_grid_viewport"
        } else {
            "grid"
        };
        assert!(grids.get(keyed(&tester, grid)).is_some());

        key(&mut tester, KeyCode::Tab);
        let focus = tester.tree.focused().unwrap();
        assert!(
            tester
                .tree
                .pseudo_state(focus)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
        let active_spans: Vec<_> = tester
            .snapshot()
            .nodes()
            .iter()
            .filter_map(|node| {
                let span = tester.mounted()?.source_span(node.id())?;
                let source = blueprint.source_snapshot(span.file_id)?;
                pack.relative(source.uri()?.as_str())?
                    .starts_with("components/")
                    .then_some((node.id(), span))
            })
            .collect();
        let edited_files: Vec<_> = pack
            .assets
            .iter()
            .filter(|(file, _)| file.starts_with("components/"))
            .map(|(file, (bytes, _))| {
                (
                    file.clone(),
                    format!("// Reloaded\n{}", std::str::from_utf8(bytes).unwrap()),
                )
            })
            .collect();
        for (file, updated) in edited_files {
            pack.replace(&file, updated);
        }
        let old_background = tester.tree.style(root).unwrap().background;
        let theme_file = "themes/light.fret";
        let theme_source = std::str::from_utf8(&pack.assets[theme_file].0).unwrap();
        let (before, after) = if kind == "app" {
            ("base: Color = #FFFFFF", "base: Color = #010203")
        } else {
            ("frame = #F4F4F5", "frame = #010203")
        };
        assert!(theme_source.contains(before), "{kind} light palette");
        pack.replace(theme_file, theme_source.replace(before, after));
        let updated = revision_with_content(&mut pack, "light", size, false, extra);
        tester
            .reload(updated)
            .unwrap_or_else(|error| panic!("{kind} reload: {error}"));
        tester.pump(Duration::ZERO).unwrap();
        assert_eq!(keyed(&tester, "viewport"), root);
        assert_eq!(tester.tree.focused(), Some(focus));
        if let Some(viewport) = scroll_port {
            assert_eq!(reload_scroll_viewport(&tester), viewport);
            assert_eq!(tester.tree.scroll_offset(viewport), [0.0, 48.0]);
        }
        assert_ne!(
            tester.tree.style(root).unwrap().background,
            old_background,
            "{kind}"
        );
        for (id, before) in active_spans {
            let after = tester
                .mounted()
                .unwrap()
                .source_span(id)
                .expect("component node survived reload");
            assert_eq!(after.file_id, before.file_id);
            assert_eq!(after.start, before.start + "// Reloaded\n".len());
        }
        assert!(tester.take_output().actions().is_empty());
        check_a11y_invariants(&tester.snapshot()).unwrap();
        tester.check_retained_paint().unwrap();
    }
}

fn reload_scroll_viewport(tester: &FretTester) -> NodeId {
    let [scope] = Finder::Key("reload_scroll")
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    tester
        .snapshot()
        .nodes()
        .iter()
        .find(|node| {
            node.key() == Some("scroll_area_viewport")
                && std::iter::successors(node.parent(), |&parent| tester.tree.parent(parent))
                    .any(|node| node == scope)
        })
        .expect("reload scroll viewport")
        .id()
}

#[test]
fn named_and_namespaced_registry_imports_render_identically() {
    for (kind, size, theme) in [("app", APP_SIZE, "light"), ("studio", STUDIO_SIZE, "dark")] {
        let mut pack = RegistryFixture::read(kind);
        let named = mount_gallery(revision(&mut pack, theme, size, false), size, false);
        let namespaced = mount_gallery(revision(&mut pack, theme, size, true), size, false);
        assert_eq!(
            named.draw_list().fingerprint(),
            namespaced.draw_list().fingerprint(),
            "{kind}"
        );
    }
}

fn set_workspace_palette(tester: &mut FretTester, palette: &str) {
    let variant = match palette {
        "dark" => 0u64,
        "light" => 1u64,
        "high-contrast" => 2u64,
        _ => panic!("unknown Studio palette {palette}"),
    };
    let path = mounted_path(tester, "palette");
    assert!(
        tester
            .store
            .commit_local_value(path, variant.into())
            .is_some()
    );
    tester.pump_until_settled().unwrap();
}

#[test]
fn app_gallery_keeps_checked_styles_in_rtl() {
    let mut pack = RegistryFixture::read("app");
    let source = revision(&mut pack, "light", APP_SIZE, false);
    let ltr = mount_gallery(source.clone(), APP_SIZE, false);
    let rtl = mount_gallery(source, APP_SIZE, true);

    let parts = |tester: &FretTester| {
        let radio = |group, label| {
            let [node] = Finder::Label(label)
                .and(Finder::Role(SemanticsRole::RadioButton))
                .within(Finder::Label(group).and(Finder::Role(SemanticsRole::RadioGroup)))
                .find(&tester.snapshot())
                .try_into()
                .unwrap();
            node
        };
        let [autosave] = Finder::Label("Auto-save")
            .and(Finder::Role(SemanticsRole::Switch))
            .find(&tester.snapshot())
            .try_into()
            .unwrap();
        let track = tester.tree.find_by_key(autosave, "switch_track").unwrap();
        let thumb = tester.tree.find_by_key(track, "switch_thumb").unwrap();
        let balanced = radio("Render quality", "Balanced");
        let draft = radio("Render quality", "Draft");
        let high = radio("Render quality", "High");
        let dot = tester
            .tree
            .find_by_key(balanced, "radio_dot")
            .expect("Balanced radio indicator");
        assert!(
            tester
                .tree
                .pseudo_state(balanced)
                .contains(PseudoState::CHECKED),
            "Balanced render quality must start checked"
        );
        assert_eq!(
            tester.tree.style(dot).unwrap().opacity,
            1.0,
            "Balanced radio dot must be visible"
        );
        for (other_label, other) in [("Draft", draft), ("High", high)] {
            assert!(
                !tester
                    .tree
                    .pseudo_state(other)
                    .contains(PseudoState::CHECKED),
                "{other_label} render quality must start unchecked"
            );
            let other_dot = tester.tree.find_by_key(other, "radio_dot").unwrap();
            assert_eq!(
                tester.tree.style(other_dot).unwrap().opacity,
                0.0,
                "{other_label} radio dot must be hidden"
            );
        }
        [
            ("Auto-save track", track),
            ("Auto-save thumb", thumb),
            ("Balanced marker", tester.tree.parent(dot).unwrap()),
            ("Balanced dot", dot),
            ("Workspace segment", radio("Gallery section", "Workspace")),
            ("Overview segment", radio("Preview view", "Overview")),
        ]
    };
    for ((name, ltr_id), (_, rtl_id)) in parts(&ltr).into_iter().zip(parts(&rtl)) {
        let left = ltr.tree.style(ltr_id).unwrap();
        let right = rtl.tree.style(rtl_id).unwrap();
        assert_eq!(right.background, left.background, "{name} background");
        assert_eq!(right.corners, left.corners, "{name} corners");
        assert_eq!(right.border_color, left.border_color, "{name} border");
        assert_eq!(right.decoration, left.decoration, "{name} decoration");
        let [x, y] = ltr.tree.transform(ltr_id).unwrap_or_default().translate;
        let expected = if name == "Auto-save thumb" {
            assert!(x > 0.0, "checked thumb must translate in LTR");
            [-x, y]
        } else {
            [x, y]
        };
        assert_eq!(
            rtl.tree.transform(rtl_id).unwrap_or_default().translate,
            expected,
            "{name} translation"
        );
    }
}

fn assert_workspace_palette_matches_viewport(theme: &str) -> FretTester {
    let mut pack = RegistryFixture::read("studio");
    let blueprint = studio_workspace(&mut pack, theme);
    let tester = mount_gallery(blueprint, STUDIO_SIZE, false);
    let background = |key| tester.tree.style(keyed(&tester, key)).unwrap().background;
    assert_eq!(
        background("studio_gallery"),
        background("viewport"),
        "{theme}"
    );
    tester
}

#[test]
fn studio_light_gallery_palette_matches_viewport() {
    assert_workspace_palette_matches_viewport("light");
}

#[test]
fn studio_high_contrast_gallery_palette_matches_viewport() {
    assert_workspace_palette_matches_viewport("high-contrast");
}

#[test]
fn studio_dark_gallery_palette_matches_viewport_and_can_switch_live() {
    let mut tester = assert_workspace_palette_matches_viewport("dark");
    let row = outliner(&tester)
        .row_node_by_key(&CAMERA_KEY.into())
        .unwrap();
    let label = tester.tree.find_by_key(row, "label").unwrap();
    for theme in ["light", "dark", "high-contrast", "light"] {
        set_workspace_palette(&mut tester, theme);
        let paint = registry_palette("studio", theme);
        assert_eq!(
            outliner(&tester).row_node_by_key(&CAMERA_KEY.into()),
            Some(row)
        );
        assert_eq!(tester.tree.find_by_key(row, "label"), Some(label));
        assert_eq!(
            tester.tree.style(row).unwrap().background,
            paint("$surface.selected-secondary")
        );
        assert!(tester.tree.set_accessibility_focus(tester.root(), row));
        tester.pump(Duration::ZERO).unwrap();
        assert_eq!(
            tester.tree.style(row).unwrap().background,
            paint("$accent.subtle")
        );
        tester.tree.clear_focus_for_seat(fret_core::SeatId::PRIMARY);
        tester.pump(Duration::ZERO).unwrap();
        assert_eq!(tester.tree.node_foreground(label), paint("$text.primary"));
    }
}

#[test]
fn app_gallery_floating_toast_does_not_shift_viewport_layout() {
    let mut pack = RegistryFixture::read("app");
    let mut tester = mount_gallery(
        revision(&mut pack, "light", APP_SIZE, false),
        APP_SIZE,
        false,
    );
    let scroll_port = tester
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&node| tester.mounted().unwrap().part(node) == Some("viewport"))
        .expect("gallery scroll viewport");
    let before = tester.tree.bounds(scroll_port).unwrap();
    let toast_node = tester
        .tree
        .find_by_key(tester.root(), "toast_viewport")
        .expect("toast_viewport node");
    let deck = tester.base.control(toast_node).expect("toast controller");
    let id = tester
        .base
        .push_toast(
            &mut tester.tree,
            deck,
            fret_base::Toast::new("Settings applied."),
        )
        .unwrap();
    tester.pump_until_settled().unwrap();
    let after = tester.tree.bounds(scroll_port).unwrap();
    assert_eq!(
        before, after,
        "floating ToastViewport must not resize or shift the gallery scroll viewport"
    );
    assert_eq!(
        tester.tree.surface_layers(tester.root()).count(),
        0,
        "stacked ToastViewport should not hold permanent portal layers"
    );
    let card_node = tester
        .base
        .toast_presentations(deck)
        .find(|card| card.id() == id)
        .and_then(|card| card.node())
        .expect("visible toast card");
    let card_bounds = tester.tree.visual_bounds(card_node).expect("toast bounds");
    assert!(
        card_bounds.width > 120.0 && card_bounds.height > 24.0,
        "toast card should render with non-empty bounds: {card_bounds:?}"
    );
    assert!(
        card_bounds.x + card_bounds.width <= APP_SIZE[0] as f32 + 1.0
            && card_bounds.y + card_bounds.height <= APP_SIZE[1] as f32 + 1.0
            && card_bounds.x > (APP_SIZE[0] as f32) * 0.5
            && card_bounds.y > (APP_SIZE[1] as f32) * 0.5,
        "floating toast should anchor in the bottom-end corner of the viewport: {card_bounds:?}"
    );
    if let Some(path) = std::env::var_os("FRET_GALLERY_TOAST_PROOF_PNG") {
        let capture = fret_test::golden::CpuGoldenRenderer::default()
            .capture(&tester)
            .unwrap();
        capture
            .image()
            .save_png(std::path::Path::new(&path))
            .unwrap();
    }
}
