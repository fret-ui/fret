use std::{path::PathBuf, time::Duration};

use fret_core::{
    InputEvent, KeyCode, KeyStroke, NavDirection, PointerButton, PointerId, WakeDemand,
    input::PointerPhase,
    semantics::{SemanticsActions, SemanticsRole},
    text::TextContent,
};
use fret_data::{DataStore, UiValue};
use fret_test::{Finder, FretTester};

use crate::{
    capture_gpu,
    fixtures::{RegistryFixture, mounted_path},
};

const SPECIMEN_SIZE: [u32; 2] = [920, 440];

fn specimen_source(theme_import: &str, theme_name: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    Badge,
    Card,
    ChoiceItem,
    Combobox,
    ComboboxClear,
    ComboboxContent,
    ComboboxCreateItem,
    ComboboxEmpty,
    ComboboxGroup,
    ComboboxInput,
    ComboboxItem,
    ComboboxLabel,
    ComboboxList,
    ComboboxRoot,
    ComboboxSeparator,
    Select,
    SelectContent,
    SelectEmpty,
    SelectGroup,
    SelectItem,
    SelectLabel,
    SelectRoot,
    SelectTrigger,
    SelectValue,
    {theme_import},
}} from "@fret_ui/app"

export component Main() {{
    state select_value: String? = "next"
    state combo_value: String? = "svelte"
    state legacy_select: RowKey? = 2u64
    state legacy_combo: RowKey? = 3u64
    let legacy_items: List<ChoiceItem> = [
        {{ id: 1u64, label: "Draft (1x)" }},
        {{ id: 2u64, label: "Balanced (2x)" }},
        {{ id: 3u64, label: "Production (4x)" }},
    ]
    col(
        w: 920dp,
        h: 440dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        row(w: 100%, gap: 16dp, align_y: .start) {{
            Card(w: 1fr, title: "Compound Select") {{
                text(
                    "SelectRoot + SelectTrigger + SelectContent + SelectItem",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                SelectRoot::<String>(
                    key: "compound_select_root",
                    label: "Target framework",
                    value <=> select_value,
                ) {{
                    SelectTrigger(
                        key: "compound_select_trigger",
                        label: "Target framework",
                        placeholder: "Select a framework...",
                    ) {{
                        SelectValue(
                            key: "compound_select_value",
                            placeholder: "Select a framework...",
                        )
                    }}
                    SelectContent(
                        key: "compound_select_content",
                        label: "Target framework",
                        max_height: 260dp,
                        grouped: true,
                    ) {{
                        SelectGroup(heading: "Web Frameworks", show_separator: false) {{
                            SelectItem(
                                key: "sel_next",
                                value: "next",
                                label: "Next.js",
                                description: "React full-stack",
                            )
                            SelectItem(
                                key: "sel_svelte",
                                value: "svelte",
                                label: "SvelteKit",
                                description: "Vite-powered SSR",
                            )
                            SelectItem(
                                key: "sel_astro",
                                value: "astro",
                                label: "Astro",
                                description: "Content islands",
                            )
                        }}
                        SelectGroup(heading: "Native") {{
                            SelectItem(
                                key: "sel_fret",
                                value: "fret",
                                label: "Fret UI",
                                description: "Retained Rust GPU",
                            )
                            SelectItem(
                                key: "sel_legacy",
                                value: "legacy",
                                label: "Legacy DOM",
                                disabled: true,
                            )
                        }}
                        SelectEmpty()
                    }}
                }}
            }}

            Card(w: 1fr, title: "Compound Inline Combobox") {{
                text(
                    "ComboboxRoot + ComboboxInput (show_clear) + rich ComboboxItem",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                ComboboxRoot::<String>(
                    key: "compound_combo_root",
                    label: "Runtime stack",
                    value <=> combo_value,
                    creatable: true,
                ) {{
                    ComboboxInput(
                        key: "compound_combo_anchor",
                        label: "Runtime stack",
                        placeholder: "Search framework...",
                        show_clear: true,
                    )
                    ComboboxContent(key: "compound_combo_content") {{
                        ComboboxList(max_height: 240dp, grouped: true) {{
                            ComboboxGroup(show_separator: false) {{
                                ComboboxLabel(label: "Recommended")
                                ComboboxItem(key: "cmb_next", value: "next", label: "Next.js") {{
                                    row(w: 1fr, align_y: .center, gap: 8dp) {{
                                        text("Next.js", w: 1fr, truncate: true, selectable: false, a11y: .decorative) as export part option_label
                                        Badge(label: "SSR")
                                    }}
                                }}
                                ComboboxItem(key: "cmb_svelte", value: "svelte", label: "SvelteKit") {{
                                    row(w: 1fr, align_y: .center, gap: 8dp) {{
                                        text("SvelteKit", w: 1fr, truncate: true, selectable: false, a11y: .decorative) as export part option_label
                                        Badge(label: "Vite", tone: .Info)
                                    }}
                                }}
                                ComboboxItem(key: "cmb_astro", value: "astro", label: "Astro") {{
                                    row(w: 1fr, align_y: .center, gap: 8dp) {{
                                        text("Astro", w: 1fr, truncate: true, selectable: false, a11y: .decorative) as export part option_label
                                        Badge(label: "Static", tone: .Success)
                                    }}
                                }}
                            }}
                            ComboboxGroup(show_separator: false) {{
                                ComboboxSeparator()
                                ComboboxLabel(label: "Native")
                                ComboboxItem(key: "cmb_fret", value: "fret", label: "Fret UI") {{
                                    row(w: 1fr, align_y: .center, gap: 8dp) {{
                                        text("Fret UI", w: 1fr, truncate: true, selectable: false, a11y: .decorative) as export part option_label
                                        Badge(label: "GPU", tone: .Warning)
                                    }}
                                }}
                                ComboboxItem(
                                    key: "cmb_default",
                                    value: "remix",
                                    label: "Remix",
                                    description: "Nested routing",
                                )
                            }}
                            ComboboxEmpty()
                            ComboboxCreateItem(key: "cmb_create")
                        }}
                    }}
                }}
            }}

            Card(w: 1fr, title: "Config Facades") {{
                text(
                    "Backwards-compatible Select(...) & Combobox(...)",
                    font_size: $AppTokens.font.size_xs,
                    color: $AppTokens.text.muted,
                    selectable: false,
                )
                Select::<RowKey>(
                    label: "Render preset",
                    value <=> legacy_select,
                    options: legacy_items,
                )
                Combobox(
                    label: "Export profile",
                    value <=> legacy_combo,
                    items: legacy_items,
                )
            }}
        }}
    }}
}}
"#
    )
}

fn mount_specimen(theme_import: &str, theme_name: &str) -> FretTester {
    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "p73-compound.fret",
        specimen_source(theme_import, theme_name),
    );
    let store = DataStore::new();
    let mut tester = FretTester::mount_with_store(
        pack.load("p73-compound.fret"),
        "Main",
        (SPECIMEN_SIZE[0] as f32, SPECIMEN_SIZE[1] as f32),
        fret_base::CONTROL_TAGS,
        store,
    )
    .expect("mount compound Select + Combobox specimen");
    tester.pump(Duration::ZERO).unwrap();
    tester
}

fn save_if_requested(ui: &FretTester, name: &str) {
    let capture = capture_gpu(ui, SPECIMEN_SIZE).unwrap();
    assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
    assert!(
        ui.draw_list()
            .glyphs()
            .iter()
            .all(|glyph| glyph.key.glyph_id != 0),
        "{name} contains missing glyph"
    );
    if let Some(dir) = std::env::var_os("FRET_CAPTURE_P73_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(name)).unwrap();
    }
}

fn center_of(ui: &FretTester, key: &str) -> [f32; 2] {
    let id = ui
        .tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing key `{key}`"));
    let rect = ui.tree.visual_bounds(id).unwrap();
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn press_key(ui: &mut FretTester, key: KeyCode) {
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Default::default()),
        repeat: false,
    });
    ui.pump(Duration::from_millis(16)).unwrap();
}

fn collect_plain_texts(tree: &fret_core::UiTree, node: fret_core::NodeId, out: &mut Vec<String>) {
    if let Some(TextContent::Plain(text)) = tree.text_content(node) {
        out.push(text.to_owned());
    }
    for &child in tree.children(node) {
        collect_plain_texts(tree, child, out);
    }
}

fn click_key(ui: &mut FretTester, key: &str) {
    let pt = center_of(ui, key);
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(160)).unwrap();
}

#[test]
fn compound_select_and_combobox_visual_and_runtime_parity() {
    for (slug, theme_import, theme_name) in [
        ("dark", "dark", "dark"),
        ("light", "light", "light"),
        ("hc", "high_contrast", "high_contrast"),
    ] {
        let mut ui = mount_specimen(theme_import, theme_name);

        // 1. Open compound Select via click -> verify exact popup-to-trigger width match.
        click_key(&mut ui, "compound_select_trigger");
        let trigger = ui
            .tree
            .find_by_key(ui.root(), "compound_select_trigger")
            .unwrap();
        let content = ui
            .tree
            .find_by_key(ui.root(), "compound_select_content")
            .unwrap();
        let trigger_w = ui.tree.bounds(trigger).unwrap().width;
        let popup_w = ui.tree.layer_placement(content).unwrap().bounds.width;
        assert!(
            (popup_w - trigger_w).abs() <= 0.5,
            "{slug}: Select popup width {popup_w} != trigger width {trigger_w}"
        );

        // Hover Next.js, then press ArrowDown to SvelteKit -> assert SINGLE active cursor (no dual gray bars).
        let next_pt = center_of(&ui, "sel_next");
        ui.dispatch(PointerPhase::Move([10.0, 0.0]).at(PointerId::Mouse, next_pt));
        ui.pump(Duration::from_millis(16)).unwrap();
        press_key(&mut ui, KeyCode::Arrow(NavDirection::Down));

        let sel_ids = [
            "sel_next",
            "sel_svelte",
            "sel_astro",
            "sel_fret",
            "sel_legacy",
        ]
        .map(|k| ui.tree.find_by_key(ui.root(), k).unwrap());
        let active_count = sel_ids
            .iter()
            .filter(|&&id| ui.tree.state_attr(id, "data-active") == Some("true"))
            .count();
        assert_eq!(
            active_count, 1,
            "{slug}: expected exactly 1 active SelectItem"
        );
        assert_eq!(
            ui.tree.state_attr(sel_ids[1], "data-active"),
            Some("true"),
            "{slug}: SvelteKit must be the single active cursor"
        );
        // Verify computed background fill enforces a single active highlight (hovered Next.js must NOT be highlighted outside HC).
        let next_bg = ui.tree.style(sel_ids[0]).unwrap().background;
        let svelte_bg = ui.tree.style(sel_ids[1]).unwrap().background;
        let astro_bg = ui.tree.style(sel_ids[2]).unwrap().background;
        if slug != "hc" {
            assert_eq!(
                next_bg.a, 0.0,
                "{slug}: stale hovered SelectItem must have transparent bg when ArrowDown moved active cursor"
            );
        } else {
            assert_eq!(
                astro_bg.a, 0.0,
                "hc: unselected non-active SelectItem must keep transparent bg"
            );
        }
        assert!(
            svelte_bg.a > 0.9,
            "{slug}: active SelectItem must have visible elevated highlight fill, got {svelte_bg:?}"
        );
        if slug == "dark" {
            let expected = fret_render::Color::from_srgb8(0x26, 0x26, 0x26, 0xFF);
            assert!(
                (svelte_bg.r - expected.r).abs() < 1e-3
                    && (svelte_bg.g - expected.g).abs() < 1e-3
                    && (svelte_bg.b - expected.b).abs() < 1e-3,
                "dark active SelectItem must match shadcn Neutral --accent #262626, got {svelte_bg:?} vs {expected:?}"
            );
        } else if slug == "light" {
            let expected = fret_render::Color::from_srgb8(0xF5, 0xF5, 0xF5, 0xFF);
            assert!(
                (svelte_bg.r - expected.r).abs() < 1e-3
                    && (svelte_bg.g - expected.g).abs() < 1e-3
                    && (svelte_bg.b - expected.b).abs() < 1e-3,
                "light active SelectItem must match shadcn Neutral --accent #F5F5F5, got {svelte_bg:?} vs {expected:?}"
            );
        } else {
            let hc_style = ui.tree.style(sel_ids[1]).unwrap();
            assert!(
                hc_style.border_color.a > 0.9 && hc_style.border_width >= 1.0,
                "hc active SelectItem must carry an explicit high-contrast border"
            );
        }
        // Selected Next.js shows resting right-aligned CheckIcon (opacity 1.0); unselected SvelteKit keeps it hidden (0.0).
        let next_check = ui.tree.find_by_key(sel_ids[0], "choice_checkmark").unwrap();
        let svelte_check = ui.tree.find_by_key(sel_ids[1], "choice_checkmark").unwrap();
        assert_eq!(
            ui.tree.style(next_check).map(|s| s.opacity),
            Some(1.0),
            "{slug}: selected SelectItem must display CheckIcon"
        );
        assert_eq!(
            ui.tree.style(svelte_check).map(|s| s.opacity),
            Some(0.0),
            "{slug}: unselected active SelectItem must hide CheckIcon"
        );
        // Verify SelectTrigger semantics: ComboBox role + active_descendant pointing at SvelteKit.
        let trigger_sem = ui.tree.control_semantics(trigger).unwrap();
        assert_eq!(trigger_sem.role, SemanticsRole::ComboBox);
        assert_eq!(trigger_sem.active_descendant, Some(sel_ids[1]));
        assert_eq!(
            ui.tree.control_semantics(sel_ids[1]).unwrap().role,
            SemanticsRole::Option
        );
        // Outside high-contrast, items must carry zero focus outline (outline-hidden).
        if slug != "hc" {
            for &id in &sel_ids {
                let outline_w = ui
                    .tree
                    .style(id)
                    .and_then(|s| s.decoration.map(|d| d.ring_width))
                    .unwrap_or(0.0);
                assert_eq!(outline_w, 0.0, "{slug}: SelectItem must be outline-hidden");
            }
        }
        save_if_requested(&ui, &format!("p73-compound-{slug}-select-open.png"));

        // Click SvelteKit to commit selection -> popup closes AND SelectTrigger must have NO sticky focus ring.
        click_key(&mut ui, "sel_svelte");
        let committed = mounted_path(&ui, "select_value");
        assert_eq!(ui.store.get(committed), Some(&UiValue::from("svelte")));
        assert!(ui.tree.layer_surface(content).is_none());
        let trigger_ring = ui
            .tree
            .style(trigger)
            .and_then(|s| s.decoration.map(|d| d.ring_width))
            .unwrap_or(0.0);
        assert_eq!(
            trigger_ring, 0.0,
            "{slug}: clicked SelectTrigger must not keep a sticky focus ring after selection"
        );

        // 2. Open compound inline Combobox via trailing chevron -> popup width matches FULL anchor frame!
        click_key(&mut ui, "combobox_trigger");
        let anchor = ui
            .tree
            .find_by_key(ui.root(), "compound_combo_anchor")
            .unwrap();
        let combo_content = ui
            .tree
            .find_by_key(ui.root(), "compound_combo_content")
            .unwrap();
        let anchor_w = ui.tree.bounds(anchor).unwrap().width;
        let combo_popup_w = ui.tree.layer_placement(combo_content).unwrap().bounds.width;
        assert!(
            (combo_popup_w - anchor_w).abs() <= 0.5,
            "{slug}: Combobox popup width {combo_popup_w} != full anchor width {anchor_w}"
        );
        // Move active cursor to Astro so SvelteKit shows clean resting selected CheckIcon while Astro holds the single highlight.
        press_key(&mut ui, KeyCode::Arrow(NavDirection::Down));
        save_if_requested(&ui, &format!("p73-compound-{slug}-combobox-open.png"));

        // Verify childless ComboboxItem delegates slots cleanly so default label + description mount.
        let cmb_default = ui.tree.find_by_key(ui.root(), "cmb_default").unwrap();
        let default_desc = ui
            .tree
            .find_by_key(cmb_default, "choice_description")
            .expect("childless ComboboxItem must preserve default description slot");
        assert!(
            matches!(
                ui.tree.text_content(default_desc),
                Some(TextContent::Plain("Nested routing"))
            ),
            "{slug}: expected childless ComboboxItem description 'Nested routing'"
        );
        let mut default_texts = Vec::new();
        collect_plain_texts(&ui.tree, cmb_default, &mut default_texts);
        assert!(
            default_texts.iter().any(|t| t == "Remix"),
            "{slug}: childless ComboboxItem must render default label 'Remix', got {default_texts:?}"
        );

        // Verify inline ComboboxInput a11y: input owns ComboBox + COLLAPSE + active_descendant; chevron trigger is Button.
        let input = ui.tree.find_by_key(ui.root(), "combobox_input").unwrap();
        let chevron = ui.tree.find_by_key(ui.root(), "combobox_trigger").unwrap();
        let input_sem = ui.tree.control_semantics(input).unwrap();
        assert_eq!(input_sem.role, SemanticsRole::ComboBox);
        assert!(input_sem.actions.contains(SemanticsActions::COLLAPSE));
        assert!(input_sem.active_descendant.is_some());
        let chevron_sem = ui.tree.control_semantics(chevron).unwrap();
        assert_eq!(chevron_sem.role, SemanticsRole::Button);
        assert!(!chevron_sem.actions.contains(SemanticsActions::COLLAPSE));

        // 3. Inline typing filters options and shows ComboboxCreateItem cleanly (capture dark typing state).
        assert_eq!(ui.tree.focused(), Some(input));
        assert!(ui.tree.set_text_selection_utf16(input, [0, 9]));
        ui.dispatch(InputEvent::TextCommit("kit".into()));
        ui.pump(Duration::from_millis(32)).unwrap();
        let cmb_svelte = ui.tree.find_by_key(ui.root(), "cmb_svelte").unwrap();
        let cmb_next = ui.tree.find_by_key(ui.root(), "cmb_next").unwrap();
        let cmb_create = ui.tree.find_by_key(ui.root(), "cmb_create").unwrap();
        assert!(ui.tree.is_painted(cmb_svelte));
        assert!(!ui.tree.is_painted(cmb_next));
        assert!(ui.tree.is_painted(cmb_create));
        if slug == "dark" {
            save_if_requested(&ui, "p73-compound-dark-combobox-typing.png");
        }

        // 4. Clicking ComboboxClear clears value & query and hides clear affordance.
        let clear = ui.tree.find_by_key(ui.root(), "combobox_clear").unwrap();
        assert!(ui.tree.is_painted(clear));
        click_key(&mut ui, "combobox_clear");
        let combo_path = mounted_path(&ui, "combo_value");
        assert_eq!(ui.store.get(combo_path), Some(&UiValue::Null));
        assert!(!ui.tree.is_painted(clear));

        // 5. Tab out of inline input, admit pending frame requests, and verify WakeDemand::Parked + 0 B idle pump.
        if slug == "dark" {
            press_key(&mut ui, KeyCode::Tab);
            let _ = ui.pump_until_settled().unwrap();
            ui.tree.admit_anim_frame_requests(ui.root());
            let idle = ui.pump(Duration::from_millis(16)).unwrap();
            assert_eq!(
                idle.wake(),
                WakeDemand::Parked,
                "settled compound Select/Combobox must park; wake sources: {:?}",
                ui.tree
                    .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns())
            );
            for _ in 0..4 {
                let frame = ui.pump(Duration::from_millis(16)).unwrap();
                assert_eq!(frame.wake(), WakeDemand::Parked);
                assert!(
                    !frame.repainted(),
                    "parked compound Select/Combobox must not repaint"
                );
            }
        }
        // Verify Finder::Role discovers the mounted ComboBox controls (Select + Combobox + facades, never duplicate chevron).
        let comboboxes = ui.find_all(&Finder::Role(SemanticsRole::ComboBox));
        assert!(
            comboboxes.len() >= 4,
            "{slug}: expected >= 4 ComboBox semantic controls, got {}",
            comboboxes.len()
        );
        assert!(
            !comboboxes.contains(&chevron),
            "{slug}: inline chevron trigger must NOT register as a duplicate ComboBox"
        );
    }
}
