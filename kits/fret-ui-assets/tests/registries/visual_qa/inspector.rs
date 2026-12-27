use std::borrow::Cow;

use fret_core::{
    semantics::{SemanticsFlags, SemanticsRole},
    text::TextContent,
};
use fret_data::{DataStore, FieldKind, UiReflect, UiSchema, UiValue, fret_schema};
use fret_inspector::{
    DocumentId, InspectorController, InspectorModel, InspectorParts, InspectorTargets,
    ModelInspectorParts, TargetId, TargetRef,
};
use fret_render::Color;
use fret_test::{Finder, FretTester};

gpu_only! { use super::pixels; }
use super::{
    SCALE, ScaleContext, changed_points, configure, contains_ink, content, glyph_outline,
    logical_size, set_text_ink, settle, text_glyphs_with_clip, visual,
};
use crate::{
    craft_harness::{SceneBuilder, capture_fixture, only, record},
    fixtures::{RegistryFixture, keyed, mount_registry_fixture, set_list, tags, text},
};

#[test]
fn asset_captions_keep_complete_glyphs_in_narrow_tiles_at_double_text_scale() {
    use fret_core::layout::Direction;

    const SOURCE: &str = r#"@fret(1)
import { AssetGrid, AssetTile, StudioTokens, studio_light } from "@fret_ui/studio"

export component Scene() {
    col(w: 100vw, h: 100vh, pad: 8dp, gap: 8dp, bg: $StudioTokens.surface.panel,
        color: $StudioTokens.text.primary, text_style: $StudioTokens.font.body)
        @theme(apply: studio_light) {
        AssetTile(label: "Ảngström Geometry")
        AssetGrid(label: "Assets", view_height: 184dp,
            assets: [{ id: 1u64, label: "ObservatoryTexture" }])
    }
}
"#;
    for direction in [Direction::Ltr, Direction::Rtl] {
        let size = [124, 440];
        let mut ui = SceneBuilder::new(SOURCE, size)
            .font_scale(2.0)
            .direction(direction)
            .mount();
        let viewport = fret_render::Rect::new(0.0, 0.0, size[0] as f32, size[1] as f32);
        let preview = match direction {
            Direction::Ltr => "studio-asset-captions-2x.png",
            Direction::Rtl => "studio-asset-captions-2x-rtl.png",
        };
        capture_fixture(&mut ui, preview);
        let standalone = only(
            &ui,
            Finder::Label("Ảngström Geometry").and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(visual(&ui, standalone).height > 74.0);
        let mut outlines = ScaleContext::new();
        for (label, red) in [("Ảngström Geometry", 77), ("ObservatoryTexture", 78)] {
            let caption = crate::craft_harness::required_text(&ui, label);
            let row = ui.tree.parent(caption).unwrap();
            let tile = ui.tree.parent(row).unwrap();
            let caption_area = content(&ui, row);
            let marker = Color::from_srgb8(red, 57, 145, 255);
            set_text_ink(&mut ui, caption, marker);
            settle(&mut ui);
            let glyphs: Vec<_> = text_glyphs_with_clip(&ui)
                .filter_map(|(ink, glyph, clip)| (ink == marker).then_some((glyph, clip)))
                .collect();
            assert!(
                !glyphs.is_empty(),
                "{direction:?} {label} at {:?} inside {:?}",
                visual(&ui, caption),
                visual(&ui, tile)
            );
            super::assert_glyph_text(
                &ui,
                &glyphs.iter().map(|(glyph, _)| *glyph).collect::<Vec<_>>(),
                label,
            );
            assert!(
                glyphs.windows(2).any(|pair| pair[0].0.y != pair[1].0.y),
                "{label} must wrap"
            );
            for ((glyph, clip), ch) in glyphs.into_iter().zip(label.chars()) {
                if ch.is_whitespace() {
                    continue;
                }
                let ink = glyph_outline(&ui, &mut outlines, glyph);
                for area in [
                    viewport,
                    caption_area,
                    visual(&ui, tile),
                    clip.expect("tile clip"),
                ] {
                    assert!(
                        contains_ink(area, ink),
                        "{direction:?} {label}/{ch}: {ink:?} outside {area:?}"
                    );
                }
            }
        }
    }
}

struct InspectorScene;

impl UiReflect for InspectorScene {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Owned(fret_schema!("Scene Object";
            "name" => "Name", FieldKind::String, read_only = true;
            "position" => "Position", FieldKind::Vec3 { drag_speed: 0.012 }, category = "Transform";
            "size" => "Size", FieldKind::Float {
                min: Some(0.25), max: Some(2.0), drag_speed: 0.009,
            }, category = "Transform";
            "visible" => "Visible", FieldKind::Bool, category = "Rendering";
            "tint" => "Tint", FieldKind::Color, category = "Rendering";
        ))
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        Some(match path {
            "name" => text("Sector 0001"),
            "position" => UiValue::Vec3([-1.25, 0.2, 2.75]),
            "size" => 1.4.into(),
            "visible" => UiValue::Bool(true),
            "tint" => UiValue::Color(Color::from_linear(0.179_137, 0.368_041, 0.694_331, 1.0)),
            _ => return None,
        })
    }

    fn set_field(&mut self, _: &str, _: UiValue) -> bool {
        false
    }
}

impl InspectorTargets for InspectorScene {
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect> {
        (target.document == DocumentId(1) && target.target == TargetId(1)).then_some(self)
    }

    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
        (target.document == DocumentId(1) && target.target == TargetId(1)).then_some(self)
    }
}

#[test]
fn visual_qa_studio_inspector_zero_overflow_and_visible_controls() {
    const MODEL_TYPES: &str =
        include_str!("../../../../../crates/fret-inspector/tests/fixtures/inspector_model.fret");
    // Keep the same inspector width in dp when mounting at 2× density.
    let (width, height) = logical_size();
    let size = (width * SCALE, height * SCALE);
    gpu_only! { let raster_size = [(size.0 * SCALE) as u32, (size.1 * SCALE) as u32]; }
    let mut cpu = fret_test::golden::CpuGoldenRenderer::default();
    for theme in ["dark", "light"] {
        let mut store = DataStore::new();
        let selection = store.path("selection");
        let projection = store.path("projection");
        let targets = UiValue::from(vec![1u64.into()]);
        assert!(store.set(
            selection,
            record([("document", 1u64.into()), ("targets", targets.clone())]),
        ));
        assert!(store.set(
            projection,
            record([
                ("document", 1u64.into()),
                ("targets", targets),
                ("groups", UiValue::from(Vec::<UiValue>::new())),
            ]),
        ));
        set_list(&mut store, "rows", []);
        let mut ui = configure(mount_registry_fixture(
            "studio",
            "Fixture",
            format!(
                r#"@fret(1)

import {{ InspectorModel as StudioModel, PropertyInspector, StudioTokens }} from "@fret_ui/studio"
import {{ studio_{theme} }} from "@fret_ui/studio/themes"

{model_types}

extern readonly selection: InspectorModel
extern readonly rows: List<InspectorRow>
extern readonly projection: StudioModel

export component Fixture() {{
    frame(w: 100%, h: 100%, pad: 20dp, align_y: .start, bg: $StudioTokens.surface.base)
        @theme(apply: studio_{theme}) {{
        reflection_inspector &inspector_host(model: selection, rows: rows, studio_model: projection) {{
            PropertyInspector(model: projection, w: 368dp, h: 344dp, key: "property-inspector")
        }}
    }}
}}
"#,
                model_types = MODEL_TYPES.strip_prefix("@fret(1)").unwrap(),
            ),
            size,
            store,
        ));
        let inspector = keyed(&ui, "property-inspector");
        let host = ui.mounted().unwrap().named_node("inspector_host").unwrap();
        let mut controller = InspectorController::default();
        ui.with_mount(|tree, store, _, mount| {
            ModelInspectorParts::attach(tree, store, mount, host)
                .unwrap()
                .publish(&mut controller, &InspectorScene, tree, store, mount)
                .unwrap();
        })
        .unwrap();
        settle(&mut ui);
        let panel = visual(&ui, inspector);
        assert_eq!(panel.width, 368.0 * SCALE, "{theme}");

        gpu_only! { let painted = crate::capture_gpu(&ui, raster_size).unwrap(); }
        let cpu_painted = cpu.capture(&ui).unwrap();
        let mut cells = Vec::new();
        let mut pending = vec![inspector];
        while let Some(node) = pending.pop() {
            pending.extend(ui.tree.children(node).iter().copied());
            let Some(TextContent::Plain(value)) = ui.tree.text_content(node) else {
                continue;
            };
            if value.is_empty()
                || ui
                    .tree
                    .semantic_flags(node)
                    .contains(SemanticsFlags::HIDDEN)
            {
                continue;
            }
            let mut cell = content(&ui, node);
            if !ui.tree.style(node).unwrap().clips_children() {
                // Cap trimming measures the line to the baseline. The containing row
                // supplies the vertical space for overshoot and descenders.
                let column = content(&ui, ui.tree.parent(node).unwrap());
                cell.y = column.y;
                cell.height = column.height;
            }
            assert!(
                contains_ink(panel, cell),
                "{theme}/{value}: cell {cell:?} outside inspector {panel:?}"
            );
            let mut ancestor = ui.tree.parent(node);
            while let Some(parent) = ancestor {
                if ui.mounted().unwrap().part(parent) == Some("property") {
                    let row = visual(&ui, parent);
                    assert!(
                        contains_ink(row, cell),
                        "{theme}/{value}: cell {cell:?} escaped property row {row:?}"
                    );
                    break;
                }
                ancestor = ui.tree.parent(parent);
            }
            let marker = Color::from_srgb8((cells.len() + 1).try_into().unwrap(), 71, 237, 255);
            cells.push((node, value.to_owned(), cell, marker));
        }
        for value in ["-1.25", "0.20", "2.75", "0.18", "0.37", "0.69", "1.00"] {
            assert!(
                cells.iter().any(|(_, text, _, _)| text.as_str() == value),
                "{theme}: missing numeric value {value}: {:?}",
                cells
                    .iter()
                    .map(|(_, text, _, _)| text.as_str())
                    .collect::<Vec<_>>()
            );
        }
        for reading in ["Sector 0001", "1.40"] {
            assert!(
                cells.iter().any(|(_, text, _, _)| text.as_str() == reading),
                "{theme}: missing scalar reading {reading}: {:?}",
                cells
                    .iter()
                    .map(|(_, text, _, _)| text.as_str())
                    .collect::<Vec<_>>()
            );
        }
        for label in ["Name", "Position", "Size", "Visible", "Tint"] {
            assert!(
                cells.iter().any(|(_, value, _, _)| value.as_str() == label),
                "{theme}: missing {label} label"
            );
        }
        for &(node, _, _, marker) in &cells {
            set_text_ink(&mut ui, node, marker);
        }
        settle(&mut ui);
        let mut outlines = ScaleContext::new();
        for (_, value, cell, marker) in &cells {
            let glyphs = text_glyphs_with_clip(&ui)
                .filter_map(|(ink, glyph, clip)| (ink == *marker).then_some((glyph, clip)))
                .collect::<Vec<_>>();
            assert_eq!(glyphs.len(), value.chars().count(), "{theme}/{value}");
            for ((glyph, clip), ch) in glyphs.into_iter().zip(value.chars()) {
                assert_ne!(glyph.key.glyph_id, 0, "{theme}/{value}: {ch:?}");
                if ch.is_whitespace() {
                    continue;
                }
                let ink = glyph_outline(&ui, &mut outlines, glyph);
                assert!(
                    contains_ink(*cell, ink),
                    "{theme}/{value}: glyph {ch:?} ink {ink:?} escaped cell {cell:?}"
                );
                if let Some(clip) = clip {
                    assert!(
                        contains_ink(clip, ink),
                        "{theme}/{value}: glyph {ch:?} ink {ink:?} intersects clip {clip:?}"
                    );
                }
            }
        }

        for &(node, _, _, _) in &cells {
            set_text_ink(&mut ui, node, Color::TRANSPARENT);
        }
        settle(&mut ui);
        let cpu_blank = cpu.capture(&ui).unwrap();
        let check_pixels = |renderer,
                            painted: &fret_test::golden::RgbaImage,
                            blank: &fret_test::golden::RgbaImage| {
            let mut ratios = vec![0.0_f32; cells.len()];
            for ([x, y], pixel, ground) in changed_points(painted, blank) {
                let ratio = fret_test::golden::contrast_ratio(pixel, ground);
                let index = cells
                    .iter()
                    .position(|(_, _, cell, _)| cell.contains(x, y))
                    .unwrap_or_else(|| panic!("{theme}/{renderer}: ink escaped cells at {x}, {y}"));
                ratios[index] = ratios[index].max(ratio);
            }
            for ((_, value, _, _), ratio) in cells.iter().zip(ratios) {
                assert!(
                    ratio >= 4.5,
                    "{theme}/{renderer}/{value}: ink at {ratio:.2}:1"
                );
            }
        };
        check_pixels("CPU", &cpu_painted.image, &cpu_blank.image);
        gpu_only! {
            let blank = crate::capture_gpu(&ui, raster_size).unwrap();
            check_pixels("GPU", &painted.image, &blank.image);
        }
    }
}

struct LegacyInspectorScene;

impl UiReflect for LegacyInspectorScene {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Owned(fret_schema!("Scene Object";
            "name" => "Name", FieldKind::String, read_only = true;
            "x" => "X", FieldKind::Float { min: None, max: None, drag_speed: 0.012 }, category = "Transform";
            "y" => "Y", FieldKind::Float { min: None, max: None, drag_speed: 0.012 }, category = "Transform";
            "z" => "Z", FieldKind::Float { min: None, max: None, drag_speed: 0.012 }, category = "Transform";
            "size" => "Size", FieldKind::Float { min: None, max: None, drag_speed: 0.009 }, category = "Transform";
            "visible" => "Visible", FieldKind::Bool, category = "Rendering";
        ))
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        match path {
            "x" => Some((-1.25).into()),
            "y" => Some(0.2.into()),
            "z" => Some(2.75.into()),
            _ => InspectorScene.get_field(path),
        }
    }

    fn set_field(&mut self, _: &str, _: UiValue) -> bool {
        false
    }
}

impl InspectorTargets for LegacyInspectorScene {
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect> {
        (target.document == DocumentId(1) && target.target == TargetId(1)).then_some(self)
    }

    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
        (target.document == DocumentId(1) && target.target == TargetId(1)).then_some(self)
    }
}

#[test]
fn legacy_inspector_projects_text_numeric_controls_and_a_checked_mark() {
    const ROW_TYPE: &str =
        include_str!("../../../../../crates/fret-inspector/tests/fixtures/inspector_rows.fret");
    const MODEL_TYPES: &str =
        include_str!("../../../../../crates/fret-inspector/tests/fixtures/inspector_model.fret");
    for theme in ["dark", "light"] {
        let mut pack = RegistryFixture::read("studio");
        pack.replace(
            "legacy-inspector.fret",
            format!(
                r#"@fret(1)

import {{ ScrubNumber, StudioTokens }} from "@fret_ui/studio"
import {{ studio_{theme} }} from "@fret_ui/studio/themes"

{row_type}
{model_types}

extern readonly model: InspectorModel
extern readonly projected: List<InspectorRow>
extern rows: List<InspectorFieldRow>

export component Fixture() {{
    state query: String = ""
    reflection_inspector(model: model, rows: projected, editors: rows, key: "legacy-inspector", w: 368px, bg: $StudioTokens.surface.panel)
        @theme(apply: studio_{theme}) {{
        col(w: 100%, pad: 16px) {{
            text_input(value <=> query, a11y_label: "Filter properties") as part filter
            col(gap: 4px) as part sections {{
                for property in rows key property.id {{
                    if property.kind == "string" {{
                        text(property.editor, key: "property_text")
                    }}
                    if property.kind == "float" {{
                        ScrubNumber(value: property.number_value, accessible_name: property.label)
                    }}
                    if property.kind == "bool" {{
                        checkbox(value: property.bool_value) {{
                            frame(a11y_label: property.label, w: 24px, h: 24px) @wire(headless::Checkbox::Trigger) as part trigger {{
                                icon(
                                    key: "legacy-checked-mark",
                                    path: "M5 13l4 4L19 7",
                                    w: 20px,
                                    h: 20px,
                                    stroke_width: 2px,
                                    color: $StudioTokens.text.primary,
                                )
                            }}
                        }}
                    }}
                }}
            }}
        }}
    }}
}}
"#,
                row_type = ROW_TYPE.strip_prefix("@fret(1)").unwrap(),
                model_types = MODEL_TYPES.strip_prefix("@fret(1)").unwrap(),
            ),
        );
        let mut tags = tags();
        tags.retain(|tag| tag.tag != InspectorParts::TAG_SPEC.tag);
        tags.push(InspectorParts::TAG_SPEC);
        let mut store = DataStore::new();
        set_list(&mut store, "rows", []);
        set_list(&mut store, "projected", []);
        let model = store.path("model");
        assert!(
            store.set(
                model,
                InspectorModel {
                    document: DocumentId(1),
                    targets: vec![TargetId(1)],
                }
                .to_value()
            )
        );
        let mut ui = configure(
            FretTester::mount_with_store(
                pack.load("legacy-inspector.fret"),
                "Fixture",
                logical_size(),
                &tags,
                store,
            )
            .unwrap(),
        );
        let inspector = keyed(&ui, "legacy-inspector");
        let mut controller = InspectorController::default();
        controller.set_selection(DocumentId(1), [TargetId(1)]);
        controller.refresh(&LegacyInspectorScene);
        ui.with_mount(|tree, store, _, mount| {
            InspectorParts::attach(tree, store, mount, inspector)
                .unwrap()
                .publish(&mut controller, tree, store, mount)
                .unwrap();
        })
        .unwrap();
        settle(&mut ui);
        assert_eq!(
            ui.tree
                .text_content(keyed(&ui, "property_text"))
                .map(|text| text.as_str()),
            Some("Sector 0001")
        );
        let values = Finder::Role(SemanticsRole::SpinButton).find(&ui.snapshot());
        assert_eq!(values.len(), 4, "{theme}");
        for value in ["-1.25", "0.20", "2.75", "1.40"] {
            let node = *values
                .iter()
                .find(|&&node| ui.tree.text_content(node).map(|text| text.as_str()) == Some(value))
                .unwrap_or_else(|| panic!("{theme}: missing numeric value {value}"));
            let bounds = visual(&ui, node);
            let glyphs = text_glyphs_with_clip(&ui)
                .filter(|(_, glyph, _)| bounds.contains(glyph.x, glyph.y))
                .collect::<Vec<_>>();
            assert_eq!(glyphs.len(), value.chars().count(), "{theme}/{value}");
            let mut outlines = ScaleContext::new();
            for (_, glyph, clip) in glyphs {
                let clip = clip.unwrap_or_else(|| panic!("{theme}/{value}: missing text clip"));
                assert!(contains_ink(clip, glyph_outline(&ui, &mut outlines, glyph)));
            }
        }
        let visible = only(
            &ui,
            Finder::Label("Visible").and(Finder::Role(SemanticsRole::CheckBox)),
        );
        assert!(
            ui.tree
                .semantic_flags(visible)
                .contains(SemanticsFlags::CHECKED)
        );
        gpu_only! {
            let painted = pixels::capture(&ui);
            let mark = keyed(&ui, "legacy-checked-mark");
            set_text_ink(&mut ui, mark, Color::TRANSPARENT);
            settle(&mut ui);
            let blank = pixels::capture(&ui);
            let checkbox = visual(&ui, visible);
            let ratio = changed_points(&painted.image, &blank.image)
                .map(|([x, y], pixel, ground)| {
                    assert!(checkbox.contains(x, y));
                    pixels::contrast_ratio(pixel, ground)
                })
                .fold(0.0_f32, f32::max);
            assert!(ratio >= 3.0, "{theme}: checkbox mark at {ratio:.2}:1");
        }
    }
}
