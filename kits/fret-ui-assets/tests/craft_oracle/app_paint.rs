use super::*;
use crate::craft_harness::{color_contrast, composite_over, paint_commands, text_glyphs};
use fret_core::{PointerButton, WakeDemand, input::PointerPhase};
use fret_render::{Color, Rect};

fn srgb([red, green, blue]: [u8; 3]) -> Color {
    Color::from_srgb8(red, green, blue, 255)
}

fn center(rect: Rect) -> [f32; 2] {
    [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0]
}

#[test]
fn focus_and_state_contrast_preserve_selection_marks() {
    const SOURCE: &str = r##"@fret(1)
import { AppTokens, Button, Checkbox, DataGrid, GridTileSkin, light, dark, high_contrast } from "@fret_ui/app"
export component Scene() {
    state checked: Bool? = true
    col(w: 100vw, h: 100vh, pad: 20dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: PALETTE) {
        Button(label: "Selected action", selected: true)
        Checkbox(label: "Checked choice", checked <=> checked)
        DataGrid(label: "Documents", show_header: false, selection: 1u64) {
            fill tile {
                frame(key: "tile", w: 92dp, h: 54dp, skin: GridTileSkin, item_key: 1u64) as part tile
            }
        }
        frame(key: "selection-border", size: 1dp, bg: $AppTokens.accent.selection_on_solid)
        frame(key: "pressed-fill", size: 1dp, bg: $AppTokens.accent.active)
        frame(key: "choice-fill", size: 1dp, bg: $AppTokens.accent.selection)
        frame(key: "choice-pressed", size: 1dp, bg: $AppTokens.accent.selection_active)
        frame(key: "choice-edge", size: 1dp, bg: $AppTokens.accent.selection_mark)
        frame(key: "tile-fill", size: 1dp, bg: $AppTokens.contrast.high ? $AppTokens.accent.selection_subtle : mix_color($AppTokens.accent.selection_subtle, $AppTokens.surface.pressed, 0.8))
        frame(key: "drop-edge", size: 1dp, bg: $AppTokens.status.info)
    }
}
"##;
    for palette in ["light", "dark", "high_contrast"] {
        for variant in [
            "Solid",
            "DestructiveSolid",
            "Destructive",
            "Outline",
            "Secondary",
            "Ghost",
        ] {
            let source = SOURCE.replace("PALETTE", palette).replace(
                "selected: true",
                &format!("selected: true, variant: .{variant}"),
            );
            let mut ui = SceneBuilder::new(&source, [380, 320]).mount();
            let button = only(
                &ui,
                Finder::Label("Selected action").and(Finder::Role(SemanticsRole::Button)),
            );
            let rect = required_bounds(&ui, button);
            let border = ui.tree.style(button).unwrap().border_color;
            let mut renderer = CpuGoldenRenderer::default();
            let before = renderer.capture(&ui).unwrap().into_image();
            key_down(&mut ui, KeyCode::Tab);
            for state in ["focus", "hover", "pressed"] {
                match state {
                    "hover" => ui.hover(&Finder::Id(button), true).unwrap(),
                    "pressed" => key_down(&mut ui, KeyCode::Space),
                    _ => {}
                }
                ui.pump(Duration::ZERO).unwrap();
                let style = ui.tree.style(button).unwrap();
                let ring = style.decoration.unwrap();
                if palette == "high_contrast" {
                    assert_eq!(style.border_color, border, "{palette} {variant} {state}");
                    assert_eq!((ring.ring_width, ring.ring_offset), (2.0, 2.0));
                } else {
                    assert!(
                        ring.ring_width >= 2.0,
                        "{palette} {variant} {state}: expected visible focus halo"
                    );
                }
                let after = renderer.capture(&ui).unwrap().into_image();
                let x = center(rect)[0] as u32;
                let y = rect.y.round() as u32 - 3;
                let ratio = contrast_ratio(
                    pixel_luminance(before.pixel(x, y).unwrap()),
                    pixel_luminance(after.pixel(x, y).unwrap()),
                );
                if palette == "high_contrast" {
                    assert!(ratio >= 3.0, "{palette} {variant} {state}: {ratio}");
                } else {
                    assert!(ratio > 1.05, "{palette} {variant} {state}: {ratio}");
                }
            }
        }
        let mut ui = SceneBuilder::new(&SOURCE.replace("PALETTE", palette), [380, 320])
            .high_contrast(palette == "high_contrast")
            .mount();
        let button = only(
            &ui,
            Finder::Label("Selected action").and(Finder::Role(SemanticsRole::Button)),
        );
        let choice = only(
            &ui,
            Finder::Label("Checked choice").and(Finder::Role(SemanticsRole::CheckBox)),
        );
        let token = |ui: &FretTester, key| ui.tree.style(keyed(ui, key)).unwrap().background;
        let selected_edge = token(&ui, "selection-border");
        key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(button));
        if palette == "high_contrast" {
            assert_eq!(
                ui.tree.style(button).unwrap().border_color,
                selected_edge,
                "{palette} focused selection"
            );
        } else {
            assert_eq!(
                ui.tree.style(button).unwrap().border_color.a,
                1.0,
                "{palette} focused solid button must have opaque inner keyline"
            );
        }
        ui.hover(&Finder::Id(button), true).unwrap();
        key_down(&mut ui, KeyCode::Space);
        ui.tree.set_pseudo_state(button, PseudoState::HOVERED, true);
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            ui.tree.pseudo_state(button).contains(
                PseudoState::HOVERED
                    | PseudoState::ACTIVE
                    | PseudoState::SELECTED
                    | PseudoState::FOCUS_VISIBLE
            ),
            "{palette} {:?}",
            ui.tree.pseudo_state(button)
        );
        let style = ui.tree.style(button).unwrap();
        assert_eq!(style.background, token(&ui, "pressed-fill"));
        let ring = style.decoration.unwrap();
        if palette == "high_contrast" {
            assert_eq!(style.border_color, selected_edge);
            assert_eq!((ring.ring_width, ring.ring_offset), (2.0, 2.0));
        } else {
            assert!(ring.ring_width >= 2.0);
        }
        let rect = required_bounds(&ui, button);
        let pixel_x = center(rect)[0] as u32;
        let pixel_y = rect.y.round() as u32;
        let image = CpuGoldenRenderer::default()
            .capture(&ui)
            .unwrap()
            .into_image();
        let pixel = |row| pixel_luminance(image.pixel(pixel_x, row).unwrap());
        if palette == "high_contrast" {
            assert!(
                contrast_ratio(pixel(pixel_y - 3), pixel(pixel_y - 6)) >= 3.0,
                "{palette} focus ring"
            );
        } else {
            assert!(
                contrast_ratio(pixel(pixel_y - 2), pixel(pixel_y - 6)) > 1.05,
                "{palette} focus halo"
            );
        }
        save_fixture_capture(&image, &format!("focus-state-{palette}.png"));

        ui.dispatch(InputEvent::KeyUp {
            stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
        });
        key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(choice));
        ui.hover(&Finder::Id(choice), true).unwrap();
        key_down(&mut ui, KeyCode::Space);
        ui.tree.set_pseudo_state(choice, PseudoState::HOVERED, true);
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            ui.tree.pseudo_state(choice).contains(
                PseudoState::HOVERED
                    | PseudoState::ACTIVE
                    | PseudoState::CHECKED
                    | PseudoState::FOCUS_VISIBLE
            ),
            "{palette} {:?}",
            ui.tree.pseudo_state(choice)
        );
        let mark = ui.tree.style(keyed(&ui, "checkbox_mark")).unwrap();
        let glyph = ui.tree.style(keyed(&ui, "checkbox_glyph")).unwrap();
        assert_eq!(mark.background, token(&ui, "choice-pressed"));
        assert_eq!(mark.border_color, token(&ui, "choice-pressed"));
        assert_eq!(glyph.opacity, 1.0);
        assert!(
            color_contrast(glyph.text_color, mark.background) >= 3.0,
            "{palette} check glyph"
        );

        let tile = keyed(&ui, "tile");
        ui.tree.set_pseudo_state(
            tile,
            PseudoState::HOVERED
                | PseudoState::SELECTED
                | PseudoState::DRAG_OVER
                | PseudoState::FOCUS_VISIBLE,
            true,
        );
        ui.pump(Duration::ZERO).unwrap();
        assert!(ui.tree.pseudo_state(tile).contains(
            PseudoState::HOVERED
                | PseudoState::SELECTED
                | PseudoState::DRAG_OVER
                | PseudoState::FOCUS_VISIBLE
        ));
        let style = ui.tree.style(tile).unwrap();
        assert_eq!(style.background, token(&ui, "tile-fill"));
        assert_eq!(style.border_color, token(&ui, "drop-edge"));
        assert!(style.decoration.unwrap().ring_width > 0.0);
    }
}

#[test]
fn press_paint_and_transform_snap_on_the_first_frame() {
    let mut ui = SceneBuilder::new(
        r##"@fret(1)
import { ButtonSurfaceSkin } from "@fret_ui/app"
skin Feedback {
    ...ButtonSurfaceSkin(variant: .Outline)
    @transition(prop: .bg, duration: 100ms, curve: .linear)
    @transition(prop: .border_color, duration: 100ms, curve: .linear)
    @transition(prop: .color, duration: 100ms, curve: .linear)
    @transition(prop: .transform, duration: 100ms, curve: .linear)
    when .hover && !.pressed && !.disabled {
        bg: #E9E9E9
        border_color: #404040
        color: #202020
        transform: { x: 0dp }
    }
    when .pressed && !.disabled {
        bg: #224466
        border_color: #0A3851
        color: #FFFFFF
        transform: { x: 8dp }
    }
}
component Target() wraps headless::Button {
    row(key: "target", w: 128dp, h: 40dp, skin: Feedback,
        align_x: .center, align_y: .center, a11y_label: "Press") @wire(headless::Button::Trigger) as part trigger {
        text("Press", selectable: false)
    }
}
export component Scene() { col(w: 100%, h: 100%, pad: 16dp) { Target() } }
"##,
        [200, 80],
    )
    .reduced_motion(false)
    .mount();
    let button = keyed(&ui, "target");
    ui.hover(&Finder::Id(button), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree.pseudo_state(button).contains(PseudoState::HOVERED),
        "{:?}",
        ui.tree.pseudo_state(button)
    );
    ui.pump(Duration::from_millis(150)).unwrap();
    let bounds = ui.tree.bounds(button).unwrap();
    let sample = |ui: &FretTester| {
        let (command, transform) = paint_commands(ui).find(|(cmd, _)| matches!(cmd,
            DrawCmd::SdfQuad { bounds: rect, .. } if rect.width == 128.0 && rect.height == 40.0
        )).unwrap();
        let DrawCmd::SdfQuad { fill, .. } = command else {
            unreachable!()
        };
        let border = ui
            .draw_list()
            .resolve_cmd(command)
            .unwrap()
            .quad
            .border_color;
        let text = text_glyphs(ui).next().unwrap().0;
        (
            *fill,
            border,
            text,
            transform.point([bounds.x, bounds.y])[0] - bounds.x,
        )
    };
    let hovered = (srgb([233; 3]), srgb([64; 3]), srgb([32; 3]), 0.0);
    let pressed = (srgb([34, 68, 102]), srgb([10, 56, 81]), Color::WHITE, 8.0);
    assert_eq!(sample(&ui), hovered);
    let point = center(bounds);
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
    for frame in [0, 50, 100] {
        ui.pump(Duration::from_millis(frame)).unwrap();
        assert!(ui.tree.pseudo_state(button).contains(PseudoState::ACTIVE));
        assert_eq!(sample(&ui), pressed, "during press, delta {frame} ms");
    }
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        sample(&ui),
        pressed,
        "release starts from the pressed frame"
    );
    ui.pump(Duration::from_millis(50)).unwrap();
    let (bg, border, ink, offset_x) = sample(&ui);
    assert!(bg != pressed.0 && bg != hovered.0);
    assert!(border != pressed.1 && border != hovered.1);
    assert!(ink != pressed.2 && ink != hovered.2);
    assert!((0.0..8.0).contains(&offset_x));
    ui.pump(Duration::from_millis(100)).unwrap();
    assert_eq!(sample(&ui), hovered);
}

#[test]
fn popup_presence_samples_first_open_and_mid_exit_reopen() {
    const SOURCE: &str = r##"@fret(1)
import { Popover } from "@fret_ui/app"
extern readonly open: Bool
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 20dp, bg: #203040) {
        Popover(open: open, title: "Details", trigger_label: "Show details", auto_focus: false) {
            fill body { text("Inspect the current frame", selectable: true) }
        }
    }
}
"##;
    let mut store = DataStore::new();
    let open = store.path("open");
    assert!(store.set(open, false.into()));
    let mut ui = SceneBuilder::new(SOURCE, [360, 240])
        .store(store)
        .reduced_motion(false)
        .mount();
    let panel = package_fixtures::part(&ui, "content");
    let capture = |ui: &FretTester| {
        CpuGoldenRenderer::default()
            .capture(ui)
            .unwrap()
            .into_image()
    };
    let closed = capture(&ui);
    assert!(ui.store.set(open, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.layers().contains(panel));
    let assert_opaque = |ui: &FretTester| {
        assert!(ui.tree.is_painted(panel));
        assert!(fret_test::ux_oracles::effective_node_opacity(&ui.tree, panel) >= 0.99);
    };
    assert_opaque(&ui);
    let first = capture(&ui);
    let first_bounds = required_bounds(&ui, panel);
    ui.pump(Duration::from_millis(50)).unwrap();
    assert_opaque(&ui);
    let incoming = capture(&ui);
    let incoming_bounds = required_bounds(&ui, panel);
    assert_eq!(
        ui.pump(Duration::from_millis(150)).unwrap().wake(),
        WakeDemand::Parked
    );
    let steady = capture(&ui);
    let rect = required_bounds(&ui, panel);
    assert!(first_bounds.width < incoming_bounds.width && incoming_bounds.width < rect.width);
    let (pixel_x, pixel_y) = (
        (rect.x + rect.width - 14.0) as u32,
        (rect.y + rect.height / 2.0) as u32,
    );
    let sample = |image: &fret_test::golden::RgbaImage| {
        pixel_luminance(image.pixel(pixel_x, pixel_y).unwrap())
    };
    let [off, start, mid, on] = [&closed, &first, &incoming, &steady].map(sample);
    save_fixture_capture(&closed, "presence-closed.png");
    save_fixture_capture(&first, "presence-first.png");
    save_fixture_capture(&incoming, "presence-mid.png");
    save_fixture_capture(&steady, "presence-steady.png");
    assert!(
        off < start && (start - on).abs() < 0.01 && (mid - on).abs() < 0.01,
        "first enter {off}, {start}, {mid}, {on}"
    );

    assert!(ui.store.set(open, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(40)).unwrap();
    let opacity = fret_test::ux_oracles::effective_node_opacity(&ui.tree, panel);
    assert!(opacity > 0. && opacity < 0.99);
    let exiting = sample(&capture(&ui));
    assert!(
        off < exiting && exiting < on,
        "exit {exiting}, endpoints {off}, {on}"
    );
    assert!(ui.store.set(open, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    let reopened = sample(&capture(&ui));
    assert!(
        (reopened - exiting).abs() < 0.04,
        "mid-exit reopen jumped from {exiting} to {reopened}"
    );
    assert!(ui.tree.layers().contains(panel));
    ui.pump(Duration::from_millis(50)).unwrap();
    assert!(sample(&capture(&ui)) > reopened);
    assert_eq!(
        ui.pump(Duration::from_millis(150)).unwrap().wake(),
        WakeDemand::Parked
    );
    assert_eq!(sample(&capture(&ui)), on);
    assert!(ui.store.set(open, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        ui.pump(Duration::from_millis(150)).unwrap().wake(),
        WakeDemand::Parked
    );
    assert!(!ui.tree.layers().contains(panel));
    assert_eq!(sample(&capture(&ui)), off);
}

#[test]
fn lexical_palettes_reach_projected_and_portalled_gradient_paint() {
    const SOURCE: &str = r##"@fret(1)
tokens Palette as palette {
    fill: Color = #000000
    ink: Color = #FFFFFF
    edge: Color = #FFFFFF
}
theme warm for Palette { fill = #58211D; edge = #FFAA35 }
theme cool for Palette { fill = #183C52; edge = #21D8EB }
theme contrast for Palette { ink = #FCF4D2 }
theme inner for Palette { fill = #20192E; edge = #C6A0FF }
skin Sample {
    bg: $palette.fill
    color: $palette.ink
    border: { width: 2dp, color: $palette.edge }
    border_gradient: linear_gradient(90deg, [($palette.edge, 0%), ($palette.ink, 100%)])
}
component Swatch(id: String, caption: String, ...root: Props<Layout, Paint>) {
    frame(key: id, w: 112dp, h: 36dp, align_x: .center, align_y: .center, skin: Sample, ...root) {
        text(caption, selectable: false)
    }
}
component Projected() {
    col(gap: 6dp) @theme(apply: inner) {
        Swatch(id: "inside", caption: "Inner")
        slot body
    }
}
export component Scene() {
    stack &host(key: "theme-host", w: 100%, h: 100%, bg: #0B0C10) @portal_host(space: .local, clip: .surface, modal: .local) {
        row(w: 100%, pad: 12dp, gap: 18dp) {
            col(gap: 6dp) @theme(apply: [warm, contrast]) {
                Swatch &warm_opener(id: "warm", caption: "Warm")
                Projected { fill body { Swatch(id: "warm-slot", caption: "Warm slot") } }
                Swatch(id: "warm-portal", caption: "Warm portal") @portal(to: &host)
                    @anchor_to(&warm_opener, placement: .bottom_start, gap: 96dp, collision: .none)
            }
            col(gap: 6dp) @theme(apply: [cool, contrast]) {
                Swatch &cool_opener(id: "cool", caption: "Cool")
                Projected { fill body { Swatch(id: "cool-slot", caption: "Cool slot") } }
                Swatch(id: "cool-portal", caption: "Cool portal") @portal(to: &host)
                    @anchor_to(&cool_opener, placement: .bottom_start, gap: 96dp, collision: .none)
            }
        }
    }
}
"##;
    let ui = SceneBuilder::new(SOURCE, [310, 210])
        .high_contrast(true)
        .mount();
    let ink = srgb([252, 244, 210]);
    for (prefix, bg, edge) in [
        ("warm", srgb([88, 33, 29]), srgb([255, 170, 53])),
        ("cool", srgb([24, 60, 82]), srgb([33, 216, 235])),
    ] {
        for suffix in ["", "-slot", "-portal"] {
            let name = format!("{prefix}{suffix}");
            let node = keyed(&ui, &name);
            let style = ui.tree.style(node).unwrap();
            assert_eq!((style.background, style.text_color), (bg, ink), "{name}");
            let bounds = required_bounds(&ui, node);
            let gradient = paint_commands(&ui)
                .find_map(|(cmd, transform)| {
                    let DrawCmd::SdfQuad {
                        bounds: rect, fill, ..
                    } = cmd
                    else {
                        return None;
                    };
                    let painted = transform.bounds(*rect);
                    (*fill == bg
                        && (painted.x - bounds.x).abs() < 1.0
                        && (painted.y - bounds.y).abs() < 1.0)
                        .then(|| ui.draw_list().resolve_cmd(cmd)?.decoration?.border_gradient)
                        .flatten()
                })
                .unwrap_or_else(|| panic!("no gradient draw for {name}"));
            assert_eq!(
                gradient
                    .stops()
                    .iter()
                    .map(|stop| stop.color)
                    .collect::<Vec<_>>(),
                [edge, ink]
            );
            if suffix == "-portal" {
                assert_eq!(
                    ui.tree.portal_host(node).unwrap().panel(),
                    keyed(&ui, "theme-host")
                );
            }
        }
    }
    let interior = keyed(&ui, "inside");
    assert_eq!(
        ui.tree.style(interior).unwrap().background,
        srgb([32, 25, 46])
    );
}

#[test]
fn diagnostics_wrap_and_progress_and_editor_colors_resolve() {
    const DIAGNOSTIC: &str = "MissingWorkspaceRevisionIdentifierMissingWorkspaceRevisionIdentifierMissingWorkspaceRevisionIdentifier";
    const SOURCE: &str = r##"@fret(1)
import { AppTokens, Progress, TextArea, dark, light, high_contrast } from "@fret_ui/app"
extern value: String
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: PALETTE) {
        Progress(label: "Queued", value: -40.0)
        Progress(label: "Uploaded", value: 180.0)
        TextArea(value <=> value, label: "Notes", placeholder: "Write a note", error: "DIAGNOSTIC", height: 70dp)
        frame(key: "selection-ink", size: 1dp, bg: $AppTokens.text.selection)
    }
}
"##;
    for palette in ["light", "dark", "high_contrast"] {
        let mut store = DataStore::new();
        let value = store.path("value");
        assert!(store.set(value, "".into()));
        let mut ui = SceneBuilder::new(
            &SOURCE
                .replace("PALETTE", palette)
                .replace("DIAGNOSTIC", DIAGNOSTIC),
            [300, 345],
        )
        .store(store)
        .high_contrast(palette == "high_contrast")
        .mount();
        for (name, value) in [("Queued", 0.0), ("Uploaded", 100.0)] {
            let node = only(
                &ui,
                Finder::Label(name).and(Finder::Role(SemanticsRole::ProgressIndicator)),
            );
            let semantics = ui.tree.semantic_node(node).unwrap();
            assert_eq!(semantics.label.as_deref(), Some(name));
            assert_eq!(semantics.numeric.unwrap().value(), value);
        }
        let diagnostic = required_text(&ui, DIAGNOSTIC);
        assert!(ui.tree.is_text_selectable(diagnostic));
        assert!(
            required_bounds(&ui, diagnostic).height > 32.0,
            "diagnostic did not wrap"
        );

        let editor = keyed(&ui, "text_area");
        let area = required_bounds(&ui, editor);
        let fill = ui
            .tree
            .style(keyed(&ui, "text_area_frame"))
            .unwrap()
            .background;
        let mut placeholder = text_glyphs(&ui)
            .filter(|(_, glyph)| {
                glyph.x > area.x
                    && glyph.x < area.x + area.width
                    && glyph.y > area.y
                    && glyph.y < area.y + area.height
            })
            .peekable();
        assert!(placeholder.peek().is_some(), "no painted placeholder");
        for (ink, _) in placeholder {
            assert!(
                color_contrast(composite_over(ink, fill), fill) >= 4.5,
                "{palette} placeholder"
            );
        }

        assert!(ui.store.set(value, "Reading selection".into()));
        ui.pump(Duration::ZERO).unwrap();
        assert!(ui.tree.set_focus_in(ui.root(), editor));
        assert!(ui.tree.set_text_selection_utf16(editor, [0, 7]));
        ui.pump(Duration::ZERO).unwrap();
        let selection = ui
            .tree
            .style(keyed(&ui, "selection-ink"))
            .unwrap()
            .background;
        assert!(ui.draw_list().commands().iter().any(|cmd| matches!(cmd,
            DrawCmd::SdfQuad { fill, bounds, .. } if *fill == selection && bounds.width > 10.0 && bounds.x >= area.x
        )), "{palette} selected run never painted");
        assert!(
            color_contrast(composite_over(selection, fill), fill) >= 3.0,
            "{palette} selection"
        );
    }
}
