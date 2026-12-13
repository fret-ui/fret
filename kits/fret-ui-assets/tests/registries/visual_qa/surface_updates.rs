use std::time::Duration;

use fret_core::{
    InputEvent, NodeKind,
    behaviors::{Layer, LayerKind},
};
use fret_data::{DataStore, UiValue};
#[cfg(feature = "registry-goldens")]
use fret_render::Rect;
use fret_render::{Color, DrawCmd};
use fret_test::FretTester;

#[cfg(feature = "registry-goldens")]
use super::{SIZE, ScaleContext, center, content, glyph_outline, pixels, set_text_ink};
use super::{
    TICK, assert_glyph_text, bounds, click, configure, glyphs_in, logical_size,
    mount_with_declarations, quad, settle, visual,
};
#[cfg(feature = "registry-goldens")]
use crate::craft_harness::composite_over;
use crate::{fixtures::keyed, palette::registry_palette};

#[test]
fn visual_qa_deterministic_motion_clock_and_work_budget() {
    let mut store = DataStore::new();
    let open = store.path("open");
    let checked = store.path("checked");
    assert!(store.set(open, false.into()));
    assert!(store.set(checked, false.into()));
    let mut ui = mount_with_declarations(
        "app",
        "dark",
        r#"
extern overlay_open: Bool = "open"
extern checked: Bool
"#,
        r#"
Switch(checked <=> checked)
Dialog(open <=> overlay_open, title: "Build settings")
text_input &edited(key: "edited", value: "A", w: 150px, h: 32px, color: $AppTokens.text.primary, bg: $AppTokens.surface.raised)
text_input &sibling(
    key: "sibling",
    value: "Neighbor",
    w: 150px,
    h: 32px,
    color: $AppTokens.text.primary,
    bg: $AppTokens.surface.raised,
)
"#,
        store,
    );
    settle(&mut ui);
    let panel = ui.tree.find_by_key(ui.root(), "dialog_panel").unwrap();
    let thumb = |ui: &FretTester| visual(ui, crate::package_fixtures::part(ui, "thumb"));
    let opacity = |ui: &FretTester| ui.tree.style(panel).unwrap().opacity;
    let start = thumb(&ui).x;
    let initial_nodes = ui.tree.len();
    assert!(!ui.tree.layers().contains(panel));

    assert!(ui.store.set(open, true.into()));
    assert!(ui.store.set(checked, true.into()));
    assert!(ui.pump(Duration::ZERO).unwrap().motion_busy);
    assert!(ui.pump(Duration::from_millis(32)).unwrap().motion_busy);
    let middle = thumb(&ui);
    assert!(start < middle.x);
    assert!(opacity(&ui) > 0.0 && opacity(&ui) < 1.0);
    let mid_bounds = visual(&ui, panel);
    #[cfg(feature = "registry-goldens")]
    let mut gpu = pixels::renderer();
    #[cfg(feature = "registry-goldens")]
    let mid_image = pixels::capture(&mut gpu, &ui);

    settle(&mut ui);
    assert_eq!(opacity(&ui), 1.0);
    let full_panel = visual(&ui, panel);
    assert!(full_panel.width > mid_bounds.width);
    let terminal = thumb(&ui);
    assert!(middle.x < terminal.x);
    #[cfg(feature = "registry-goldens")]
    let terminal_image = pixels::capture(&mut gpu, &ui);

    assert!(ui.store.set(open, false.into()));
    assert!(ui.pump(Duration::ZERO).unwrap().motion_busy);
    assert!(ui.pump(Duration::from_millis(32)).unwrap().motion_busy);
    let exiting = opacity(&ui);
    assert!(exiting > 0.0 && exiting < 1.0);
    assert!(ui.tree.layers().contains(panel));
    let exit_bounds = visual(&ui, panel);
    #[cfg(feature = "registry-goldens")]
    let exit_image = pixels::capture(&mut gpu, &ui);
    assert!(ui.store.set(open, true.into()));
    assert!(ui.pump(Duration::ZERO).unwrap().motion_busy);
    assert_eq!(opacity(&ui), exiting);
    assert_eq!(visual(&ui, panel), exit_bounds);
    assert!(ui.tree.layers().contains(panel));
    #[cfg(feature = "registry-goldens")]
    let reopening = pixels::capture(&mut gpu, &ui);
    settle(&mut ui);
    assert_eq!(opacity(&ui), 1.0);
    assert_eq!(visual(&ui, panel), full_panel);
    assert_eq!(ui.tree.surface_layers(ui.root()).count(), 1);
    assert_eq!(ui.tree.len(), initial_nodes);
    #[cfg(feature = "registry-goldens")]
    {
        let reopened = pixels::capture(&mut gpu, &ui);
        let point = [center(full_panel)[0], full_panel.y + 16.0];
        let fully_open = pixels::at(&terminal_image, point);
        assert_ne!(pixels::at(&mid_image, point), fully_open);
        assert_ne!(pixels::at(&exit_image, point), fully_open);
        assert_eq!(pixels::at(&reopened, point), fully_open);
        // The interactive modal owns the scrim again once it reopens. Compare
        // the same panel sample over each frame's actual composited backdrop.
        let fading_fill = pixels::linear(fully_open).modulate_alpha(exiting);
        for image in [&exit_image, &reopening] {
            let backdrop = pixels::linear(pixels::at(image, [5.0, point[1]]));
            pixels::assert_color(
                pixels::at(image, point),
                pixels::srgb(composite_over(fading_fill, backdrop)),
            );
        }
        let track = visual(&ui, crate::package_fixtures::part(&ui, "track"));
        assert!(!pixels::region(&mid_image, track).eq(pixels::region(&terminal_image, track)));
    }

    assert!(ui.store.set(open, false.into()));
    assert!(ui.store.set(checked, false.into()));
    assert!(ui.pump(Duration::ZERO).unwrap().motion_busy);
    assert!(ui.pump(Duration::from_millis(32)).unwrap().motion_busy);
    assert!((start..terminal.x).contains(&thumb(&ui).x));
    assert!(ui.tree.layers().contains(panel));
    let clock = ui.elapsed();
    ui.tree.set_reduced_motion(true);
    let snapped = ui.pump(Duration::ZERO).unwrap();
    assert_eq!(snapped.elapsed, clock);
    assert!(!snapped.motion_busy && snapped.repainted);
    assert_eq!(thumb(&ui).x, start);
    assert!(!ui.tree.layers().contains(panel));
    assert_eq!(ui.tree.len(), initial_nodes);
    let viewport = bounds(&ui, "canvas");
    let canvas = quad(&ui, viewport).0;
    assert!(ui.draw_list().commands().iter().all(|cmd| {
        !matches!(cmd, DrawCmd::SdfQuad { bounds, fill, .. } if *bounds == viewport && *fill != canvas)
    }));
    #[cfg(feature = "registry-goldens")]
    {
        let fresh = pixels::capture(&mut gpu, &ui);
        pixels::assert_color(pixels::at(&fresh, center(full_panel)), pixels::srgb(canvas));
    }
    assert_work_budget(
        &mut ui,
        #[cfg(feature = "registry-goldens")]
        &mut gpu,
    );
}

fn assert_work_budget(
    ui: &mut FretTester,
    #[cfg(feature = "registry-goldens")] gpu: &mut fret_test::golden::GoldenRenderer,
) {
    ui.track_text_reshapes(16);
    let commands = ui.draw_list().commands().len();
    assert!(commands > 0);
    #[cfg(feature = "registry-goldens")]
    let draws = pixels::capture(gpu, ui).stats.draw_calls;
    #[cfg(feature = "registry-goldens")]
    assert!(draws > 0);
    for frame in 0..10 {
        let idle = ui.pump(TICK).unwrap();
        assert!(!idle.motion_busy && !idle.repainted, "idle frame {frame}");
        assert_eq!(idle.stats.layout_passes, 0);
        assert!(!ui.reshape_tracking_overflowed());
        assert!(ui.reshaped_nodes().is_empty());
        assert_eq!(ui.draw_list().commands().len(), commands);
        #[cfg(feature = "registry-goldens")]
        {
            let stats = pixels::capture(gpu, ui).stats;
            assert_eq!(stats.atlas_rasterizations, 0, "idle frame {frame}");
            assert_eq!(stats.atlas_upload_bytes, 0, "idle frame {frame}");
            assert_eq!(stats.instance_upload_bytes, 0, "idle frame {frame}");
            assert_eq!(stats.draw_calls, draws, "idle frame {frame}");
        }
    }
    let edited = keyed(ui, "edited");
    let sibling = keyed(ui, "sibling");
    let before = glyphs_in(ui, visual(ui, sibling)).collect::<Vec<_>>();
    assert!(!before.is_empty());
    click(ui, "edited");
    ui.pump(Duration::ZERO).unwrap();
    assert!(!ui.reshape_tracking_overflowed());
    assert!(ui.reshaped_nodes().is_empty());
    assert!(ui.dispatch(InputEvent::TextCommit("Z".into())).consumed);
    let frame = ui.pump(Duration::ZERO).unwrap();
    assert!(frame.repainted);
    assert!(!ui.reshape_tracking_overflowed());
    assert_eq!(ui.reshaped_nodes(), [edited]);
    assert_eq!(
        glyphs_in(ui, visual(ui, sibling)).collect::<Vec<_>>(),
        before
    );
    #[cfg(feature = "registry-goldens")]
    {
        let changed = pixels::capture(gpu, ui).stats;
        assert!(changed.atlas_rasterizations > 0);
        assert!(changed.atlas_upload_bytes > 0);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn visual_qa_bad_reload_error_banner_and_recovery() {
    use fret_data::{
        asset::{AssetBytes, AssetUri, LoadOutcome, MemoryAssetProvider, load_blueprint},
        hot_reload::{LiveBlueprint, ReloadError, ReloadOutcome},
        patch::MountOptions,
    };

    const URI: &str = "visual-qa-reload.fret";
    const GOOD: &str = r#"@fret(1)

extern readonly canvas_color: Color
extern readonly editor_color: Color
extern readonly text_color: Color

export component Fixture() {
    col &canvas(
        key: "canvas",
        w: 512px,
        h: 384px,
        bg: canvas_color,
        pad: 20px,
        pad_top: 210px,
        gap: 16px,
    ) {
        text_input &editor(
            key: "editor",
            value: "Draft",
            w: 200px,
            h: 32px,
            bg: editor_color,
            color: text_color,
            commit: "enter",
        )
        text &status("Before", key: "status", color: text_color)
    }
}
"#;
    const BAD_LINE: &str = "state : Bool = true";
    let mut assets = MemoryAssetProvider::default();
    assets
        .insert(URI, AssetBytes::Static(GOOD.as_bytes()))
        .unwrap();
    let uri = AssetUri::new(URI).unwrap();
    let LoadOutcome::Ready(blueprint) = load_blueprint(&mut assets, &uri).unwrap() else {
        panic!("expected the complete reload fixture");
    };
    let mut live = LiveBlueprint::new(uri, &blueprint);
    let mut tree = fret_core::UiTree::new();
    let mut store = DataStore::new();
    let palette = registry_palette("app", "light");
    for (name, token) in [
        ("canvas_color", "$surface.base"),
        ("editor_color", "$surface.elevated"),
        ("text_color", "$text.primary"),
    ] {
        let path = store.path(name);
        assert!(store.set(path, UiValue::Color(palette(token))));
    }
    let mut mounted = blueprint
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Fixture", MountOptions::default())
        .unwrap();
    let root = mounted.root();
    let mut ui = configure(FretTester::new(tree, store, root, logical_size()));
    settle(&mut ui);
    let editor = keyed(&ui, "editor");
    let status = keyed(&ui, "status");
    assert!(ui.tree.set_focus_in(root, editor));
    assert!(ui.tree.set_text_selection_utf16(editor, [5, 5]));
    assert!(ui.dispatch(InputEvent::TextCommit("-live".into())).consumed);
    ui.pump(Duration::ZERO).unwrap();
    let before = ui.snapshot();
    let node_count = ui.tree.len();
    let retained = visual(&ui, editor);
    #[cfg(feature = "registry-goldens")]
    let mut gpu = pixels::renderer();
    #[cfg(feature = "registry-goldens")]
    let good_image = pixels::capture(&mut gpu, &ui);

    let invalid = format!("@fret(1)\n{BAD_LINE}\n");
    assets
        .insert(URI, AssetBytes::Shared(invalid.into_bytes().into()))
        .unwrap();
    let ReloadError::Blueprint(error) = live
        .reload(&mut assets, &mut ui.tree, root, &mut ui.store, &mut mounted)
        .unwrap_err()
    else {
        panic!("expected a syntax error");
    };
    let diagnostic = live.banner_diagnostic().unwrap();
    assert_eq!(diagnostic.message, error.diagnostics[0].message);
    assert_eq!(diagnostic.location().to_string(), format!("{URI}:2:7"));
    assert_eq!(diagnostic.snippet, BAD_LINE);
    assert_eq!(diagnostic.source().revision(), Some(2));
    ui.pump(Duration::ZERO).unwrap();
    let [banner]: [Layer; 1] = ui
        .tree
        .surface_layers(root)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(banner.kind, LayerKind::Persistent);
    let banner_bounds = visual(&ui, banner.root);
    let Some(NodeKind::Text(message)) = ui.tree.kind(banner.root) else {
        panic!("expected an error banner")
    };
    assert_eq!(
        message.as_str(),
        format!(
            "Hot reload failed\n{}: {}\n{BAD_LINE}",
            diagnostic.location(),
            diagnostic.message
        )
    );
    let fill = quad(&ui, banner_bounds).0;
    assert_eq!(fill, Color::from_srgb8(108, 25, 36, 255));
    assert!(glyphs_in(&ui, banner_bounds).count() > 0);
    assert_eq!(ui.snapshot(), before);
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "Draft-live");
    assert_eq!(visual(&ui, editor), retained);
    assert_eq!(ui.tree.len(), node_count + 1);
    #[cfg(feature = "registry-goldens")]
    {
        let broken = pixels::capture(&mut gpu, &ui);
        let banner_fill = pixels::at(&broken, [banner_bounds.x + 2.0, banner_bounds.y + 2.0]);
        pixels::assert_color(banner_fill, pixels::srgb(fill));
        let text = content(&ui, banner.root);
        let ink = pixels::ink(&broken, text, banner_fill).expect("error diagnostic ink");
        assert!(
            ink.height > 30.0,
            "banner must display the diagnostic and its source line"
        );
        let live_region = Rect::new(0.0, retained.y, SIZE[0] as f32, SIZE[1] as f32 - retained.y);
        pixels::assert_same_region(&good_image, &broken, live_region);
    }

    let repaired = GOOD.replace("Before", "After");
    assets
        .insert(URI, AssetBytes::Shared(repaired.into_bytes().into()))
        .unwrap();
    assert_eq!(
        live.reload(&mut assets, &mut ui.tree, root, &mut ui.store, &mut mounted)
            .unwrap(),
        ReloadOutcome::Applied
    );
    ui.pump(Duration::ZERO).unwrap();
    assert!(live.banner_diagnostic().is_none());
    assert!(ui.tree.surface_layers(root).next().is_none());
    assert!(ui.tree.kind(banner.root).is_none());
    assert_eq!(ui.tree.len(), node_count);
    assert_eq!(keyed(&ui, "status"), status);
    assert_eq!(
        ui.tree.text_content(status).map(|text| text.as_str()),
        Some("After")
    );
    let status_glyphs = glyphs_in(&ui, visual(&ui, status)).collect::<Vec<_>>();
    assert_glyph_text(&ui, &status_glyphs, "After");
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "Draft-live");
    assert!(
        ui.draw_list()
            .commands()
            .iter()
            .all(|cmd| !matches!(cmd, DrawCmd::SdfQuad { fill: color, .. } if *color == fill))
    );
    #[cfg(feature = "registry-goldens")]
    {
        let recovered = pixels::capture(&mut gpu, &ui);
        pixels::assert_same_region(&good_image, &recovered, banner_bounds);
        pixels::assert_same_region(&good_image, &recovered, retained);
        set_text_ink(&mut ui, status, Color::TRANSPARENT);
        ui.pump(Duration::ZERO).unwrap();
        let blank = pixels::capture(&mut gpu, &ui);
        let mut outlines = ScaleContext::new();
        for glyph in status_glyphs {
            let ink = glyph_outline(&ui, &mut outlines, glyph);
            assert!(
                pixels::region_changed(&recovered, &blank, ink),
                "missing After ink at {ink:?}"
            );
        }
    }
}
