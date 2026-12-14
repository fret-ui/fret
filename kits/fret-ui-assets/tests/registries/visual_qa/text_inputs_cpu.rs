#[test]
fn visual_qa_single_line_editors_center_and_keep_frame_clicks() {
    use fret_core::{PointerButton, PointerId, input::PointerPhase};

    let mut store = DataStore::new();
    let query = store.path("query");
    assert!(store.set(query, "png".into()));
    let mut ui = mount_fixture(
        "app",
        r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes/light.fret"
import { Input, NumberField } from "@fret_ui/app/components/field.fret"
import { SearchInput } from "@fret_ui/app/components/search_input.fret"

extern query: String = "query"

export component Fixture() {
    state name: String = "Export"
    state amount: Number? = 42
    col(w: 320px, h: 240px, pad: 20px, gap: 8px, bg: $AppTokens.surface.base) {
        Input(label: "Title", value <=> name)
        NumberField(label: "Quantity", value <=> amount)
        SearchInput(query <=> query, label: "Search exports", match_count: 1)
    }
}
"#
        .into(),
        store,
    );
    settle(&mut ui);
    let search = keyed(&ui, "search_input");
    let input_rect = visual(&ui, search);
    let mut outlines = ScaleContext::new();
    let mut found = 0usize;
    for (_, glyph) in text_glyphs(&ui) {
        let ink = glyph_outline(&ui, &mut outlines, glyph);
        if input_rect.intersection(ink).is_some() {
            found += 1;
            assert!(
                ink.y >= input_rect.y && ink.y + ink.height <= input_rect.y + input_rect.height,
                "search input descender clipped by editor bounds: ink={ink:?}, editor={input_rect:?}"
            );
        }
    }
    assert_eq!(found, 3, "expected all 3 glyphs of `png` inside editor");
    for key in ["input", "number_input", "search_input"] {
        let editor = keyed(&ui, key);
        let frame = ui.tree.parent(editor).unwrap();
        let editor_rect = visual(&ui, editor);
        let frame_rect = visual(&ui, frame);
        let top = editor_rect.y - frame_rect.y;
        let bottom = frame_rect.y + frame_rect.height - editor_rect.y - editor_rect.height;
        assert!(
            top > 2.0 && bottom > 2.0,
            "{key}: editor should fit its line inside the frame"
        );
        assert!(
            (top - bottom).abs() <= 1.0,
            "{key}: editor insets {top} and {bottom}"
        );
        let point = [
            editor_rect.x + editor_rect.width * 0.5,
            frame_rect.y + top * 0.5,
        ];
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(PointerId::Mouse, point));
        }
        assert_eq!(
            ui.tree.focused(),
            Some(editor),
            "clicking the frame focuses {key}"
        );
    }
}
