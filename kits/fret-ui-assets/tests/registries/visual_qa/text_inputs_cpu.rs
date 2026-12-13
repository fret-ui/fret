#[test]
fn visual_qa_search_input_stretches_editor_without_clipping_descenders() {
    let mut store = DataStore::new();
    let query = store.path("query");
    assert!(store.set(query, "png".into()));
    let mut ui = mount_fixture(
        "app",
        r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes/light.fret"
import { SearchInput } from "@fret_ui/app/components/search_input.fret"

extern query: String = "query"

export component Fixture() {
    col(w: 320px, h: 120px, pad: 20px, bg: $AppTokens.surface.base) {
        SearchInput(query <=> query, label: "Search exports", match_count: 1)
    }
}
"#
        .into(),
        store,
    );
    settle(&mut ui);
    let input = ui.tree.find_by_key(ui.root(), "search_input").unwrap();
    let frame = ui.tree.parent(input).unwrap();
    let input_rect = visual(&ui, input);
    let frame_rect = visual(&ui, frame);
    assert!(
        input_rect.height >= frame_rect.height - 4.0,
        "search editor must stretch to frame height instead of collapsing to cap-height: input={input_rect:?}, frame={frame_rect:?}"
    );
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
}
