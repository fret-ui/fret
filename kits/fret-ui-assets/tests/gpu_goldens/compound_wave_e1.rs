use std::{path::PathBuf, time::Duration};

use fret_base::CONTROL_TAGS;
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, PointerButton, PointerId,
    SeatId, WakeDemand,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_unobserved},
    semantics::{SemanticsRole, SortDirection as SemanticSortDirection},
    text::TextContent,
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    patch::{EnvironmentScope, MountOptions},
};
use fret_render::{DrawList, Rect};
use fret_test::{Finder, FretTester, golden::Capture};

use crate::{
    capture_gpu,
    craft_harness::{
        APP_FONTS, contrast_ratio, pixel_luminance, register_fonts, set_fixture_locale,
    },
    fixtures::RegistryFixture,
};

const SPECIMEN_SIZE: [u32; 2] = [1120, 820];
const DIALOG_SIZE: [u32; 2] = [840, 560];

fn specimen_source(theme_import: &str, theme_name: &str, width: u32, height: u32) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    Badge,
    Button,
    CardAction,
    CardContent,
    CardDescription,
    CardFooter,
    CardHeader,
    CardRoot,
    CardTitle,
    CommandDialog,
    CommandEmpty,
    CommandError,
    CommandFooter,
    CommandGroup,
    CommandInput,
    CommandItem,
    CommandList,
    CommandLoading,
    CommandRoot,
    CommandSeparator,
    CommandShortcut,
    CommandTrigger,
    TableBody,
    TableCaption,
    TableCell,
    TableFooter,
    TableHead,
    TableHeader,
    TableRoot,
    TableRow,
    TableViewport,
    active_chord_prefix,
    {theme_import},
}} from "@fret_ui/app"
import {{ Icons }} from "@fret_ui/icons"

export component Main() {{
    state query: String = ""
    state dialog_open: Bool = false
    state dialog_query: String = ""
    state subpage_theme: Bool = false
    state last_command: String = "Ready"
    state sort_asc: Bool = true
    state selected_row: String = "inv-002"
    let active_pages: List<String> = subpage_theme ? ["Theme"] : []

    col(
        key: "wave_e1_surface",
        w: {width}dp,
        h: {height}dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme_name}) {{
        provide active_chord_prefix: "Primary+K"
        row(w: 100%, align_y: .center, distribute: .space_between, gap: 12dp) {{
            col(w: 1fr, gap: 4dp) {{
                text(
                    "Wave E1: Card, Command & Table Primitives",
                    key: "wave_e1_heading",
                    font_size: $AppTokens.font.size_xl,
                    font_weight: 600,
                    selectable: false,
                )
                text(
                    f"Last command: {{last_command}}",
                    key: "wave_e1_status",
                    role: .status,
                    color: $AppTokens.text.secondary,
                    font_size: $AppTokens.font.size_sm,
                    selectable: false,
                )
            }}
            CommandDialog(
                key: "wave_e1_dialog",
                open <=> dialog_open,
                query <=> dialog_query,
                title: "Workspace Commands",
                description: "Search actions or trigger two-key shortcuts.",
            ) {{
                on dismiss => set dialog_open = false
                fill trigger {{
                    CommandTrigger(key: "wave_e1_dialog_trigger", attached: true) {{
                        Button(
                            key: "wave_e1_open_dialog_btn",
                            label: "Command Palette",
                            variant: .Outline,
                            size: .Sm,
                        )
                    }}
                }}
                CommandInput(
                    key: "wave_e1_dialog_input",
                    query <=> dialog_query,
                    placeholder: "Search modal commands...",
                )
                CommandList(max_height: 220dp) {{
                    CommandGroup(heading: "Quick Actions") {{
                        CommandItem(
                            key: "dlg_deploy",
                            value: "deploy",
                            label: "Deploy Release",
                            icon: $Icons.play,
                            keywords: "ship publish",
                        ) {{
                            on select(key) => {{
                                set last_command = key
                                set dialog_open = false
                            }}
                            CommandShortcut(strokes: ["Primary+K", "Primary+D"])
                        }}
                        CommandItem(
                            key: "dlg_diag",
                            value: "diagnostics",
                            label: "Run Diagnostics",
                            icon: $Icons.search,
                            keywords: "check lint",
                        ) {{
                            on select(key) => {{
                                set last_command = key
                                set dialog_open = false
                            }}
                            CommandShortcut(chord: "Primary+Shift+P")
                        }}
                    }}
                    CommandEmpty(label: "No modal commands matched.")
                }}
                CommandFooter(hint: "Esc Close · Enter Run")
            }}
        }}
        grid(w: 100%, cols: [1fr, 1fr], gap: 16dp) {{
            col(w: 100%, gap: 16dp) {{
                CardRoot(key: "wave_e1_card_default") {{
                    CardHeader(bordered: true) {{
                        fill action {{
                            CardAction() {{
                                Badge(label: "Active", tone: .Success)
                            }}
                        }}
                        CardTitle(title: "Release Pipeline")
                        CardDescription(
                            description: "Composable Card primitives with scoped card_* Mod parts.",
                        )
                    }}
                    CardContent() {{
                        row(w: 100%, distribute: .space_between, align_y: .center) {{
                            text("Target channel", color: $AppTokens.text.secondary, selectable: false)
                            text("v0.1.0-rc1", font_weight: 500, selectable: false)
                        }}
                        row(w: 100%, distribute: .space_between, align_y: .center) {{
                            text("GPU parity", color: $AppTokens.text.secondary, selectable: false)
                            text("RTX 4090 Verified", font_weight: 500, selectable: false)
                        }}
                    }}
                    CardFooter(bordered: true) {{
                        Button(label: "Inspect", variant: .Outline, size: .Sm)
                        Button(label: "Promote", variant: .Solid, size: .Sm)
                    }}
                }}
                CommandRoot(
                    key: "wave_e1_command_root",
                    query <=> query,
                    pages: active_pages,
                    title: "Embedded Command Palette",
                ) {{
                    on back => set subpage_theme = false
                    CommandInput(
                        key: "wave_e1_command_input",
                        query <=> query,
                        placeholder: subpage_theme ? "Select theme..." : "Type a command or search...",
                    ) {{
                        on back => set subpage_theme = false
                    }}
                    CommandList(max_height: 250dp) {{
                        CommandLoading(label: "Indexing workspace...")
                        CommandError(message: "Failed to load remote commands.")
                        CommandEmpty(key: "wave_e1_command_empty", label: "No matching commands.")
                        if subpage_theme {{
                            CommandGroup(heading: "Color Themes") {{
                                CommandItem(
                                    key: "cmd_theme_light",
                                    value: "theme_light",
                                    label: "Zinc Light",
                                    icon: $Icons.sparkles,
                                ) {{
                                    on select(key) => set last_command = key
                                }}
                                CommandItem(
                                    key: "cmd_theme_dark",
                                    value: "theme_dark",
                                    label: "Zinc Dark",
                                    icon: $Icons.palette,
                                ) {{
                                    on select(key) => set last_command = key
                                }}
                            }}
                        }} else {{
                            CommandGroup(key: "grp_nav", heading: "Navigation") {{
                                CommandItem(
                                    key: "cmd_open_file",
                                    value: "open_file",
                                    label: "Open File",
                                    icon: $Icons.folder_open,
                                    keywords: "browse workspace",
                                ) {{
                                    on select(key) => set last_command = key
                                    CommandShortcut(strokes: ["Primary+K", "Primary+O"])
                                }}
                                CommandItem(
                                    key: "cmd_theme_menu",
                                    value: "theme_menu",
                                    label: "Switch Theme",
                                    icon: $Icons.settings,
                                    detail: "Light, Dark, High Contrast",
                                    has_submenu: true,
                                ) {{
                                    on select => {{
                                        set subpage_theme = true
                                        set query = ""
                                    }}
                                    CommandShortcut(strokes: ["Primary+K", "Primary+T"])
                                }}
                            }}
                            CommandSeparator(key: "wave_e1_sep_between")
                            CommandGroup(key: "grp_actions", heading: "Actions") {{
                                CommandItem(
                                    key: "cmd_save_all",
                                    value: "save_all",
                                    label: "Save All",
                                    icon: $Icons.check,
                                    keywords: "write persist",
                                ) {{
                                    on select(key) => set last_command = key
                                    CommandShortcut(strokes: ["Primary+K", "Primary+S"])
                                }}
                                CommandItem(
                                    key: "cmd_quick_help",
                                    value: "quick_help",
                                    label: "Quick Reference",
                                    icon: $Icons.info,
                                    always_visible: true,
                                ) {{
                                    on select(key) => set last_command = key
                                    CommandShortcut(chord: "Primary+?")
                                }}
                            }}
                        }}
                    }}
                    CommandFooter(hint: "Up/Down Navigate · Enter Run · Backspace Back")
                }}
            }}
            col(w: 100%, gap: 16dp) {{
                CardRoot(key: "wave_e1_card_sm", size: .Sm) {{
                    CardHeader() {{
                        CardTitle(title: "Recent Invoices")
                        CardDescription(
                            description: "Composable TableRoot with sortable/resizable TableHead, TableFooter, and TableCaption.",
                        )
                    }}
                    CardContent() {{
                        TableRoot(key: "wave_e1_static_table", label: "Recent invoices") {{
                            TableHeader() {{
                                TableRow(row_height: 40dp) {{
                                    TableHead(
                                        key: "th_invoice",
                                        label: "Invoice",
                                        sortable: true,
                                        sort_direction: sort_asc ? .Ascending : .Descending,
                                        resizable: true,
                                        column_key: "invoice",
                                    ) {{
                                        on sort => set sort_asc = !sort_asc
                                    }}
                                    TableHead(key: "th_status", label: "Status", resizable: true, column_key: "status")
                                    TableHead(
                                        key: "th_amount",
                                        label: "Amount",
                                        numeric: true,
                                        column_key: "amount",
                                    )
                                }}
                            }}
                            TableBody() {{
                                TableRow(
                                    key: "row_inv_001",
                                    selected: selected_row == "inv-001",
                                    item_key: "inv-001",
                                ) {{
                                    TableCell(key: "first_inv_cell", label: sort_asc ? "INV-001" : "INV-003")
                                    TableCell(label: sort_asc ? "Paid" : "Pending")
                                    TableCell(
                                        label: sort_asc ? "$250.00" : "$420.00",
                                        numeric: true,
                                    )
                                }}
                                TableRow(
                                    key: "row_inv_002",
                                    selected: selected_row == "inv-002",
                                    item_key: "inv-002",
                                ) {{
                                    TableCell(label: "INV-002")
                                    TableCell(label: "Verified")
                                    TableCell(label: "$180.00", numeric: true)
                                }}
                                TableRow(
                                    key: "row_inv_003",
                                    selected: selected_row == "inv-003",
                                    item_key: "inv-003",
                                ) {{
                                    TableCell(label: sort_asc ? "INV-003" : "INV-001")
                                    TableCell(label: sort_asc ? "Pending" : "Paid")
                                    TableCell(
                                        label: sort_asc ? "$420.00" : "$250.00",
                                        numeric: true,
                                    )
                                }}
                            }}
                            TableFooter(key: "wave_e1_table_footer") {{
                                TableRow(row_height: 36dp) {{
                                    TableCell(label: "Total")
                                    TableCell(label: "3 entries")
                                    TableCell(label: "$850.00", numeric: true)
                                }}
                            }}
                            TableCaption(
                                key: "wave_e1_table_caption",
                                caption: "A list of your recent workspace invoices.",
                            )
                        }}
                    }}
                }}
                TableRoot(key: "wave_e1_virtual_table", label: "Virtualized bundle stream") {{
                    TableHeader() {{
                        TableRow(row_height: 36dp) {{
                            TableHead(label: "Artifact", resizable: true, column_key: "artifact")
                            TableHead(
                                label: "Budget",
                                resizable: true,
                                numeric: true,
                                column_key: "budget",
                            )
                        }}
                    }}
                    TableViewport(key: "wave_e1_table_viewport", viewport_height: 76dp, row_height: 32dp) {{
                        TableRow(row_height: 32dp) {{
                            TableCell(label: "fret-ui-app.fretpak")
                            TableCell(label: "0 B steady", numeric: true)
                        }}
                        TableRow(row_height: 32dp) {{
                            TableCell(label: "fret-table.gridloom")
                            TableCell(label: "100k rows", numeric: true)
                        }}
                    }}
                    TableFooter() {{
                        TableRow(row_height: 34dp) {{
                            TableCell(label: "TableViewport")
                            TableCell(label: "gridloom-core v0.3", numeric: true)
                        }}
                    }}
                    TableCaption(caption: "Composable TableViewport backed by headless::DataTable.")
                }}
            }}
        }}
    }}
}}
"#
    )
}

fn dialog_and_nested_card_source() -> String {
    r#"@fret(1)
import {
    AppTokens,
    Badge,
    Button,
    CardAction,
    CardContent,
    CardDescription,
    CardFooter,
    CardHeader,
    CardRoot,
    CardTitle,
    CommandDialog,
    CommandEmpty,
    CommandFooter,
    CommandGroup,
    CommandInput,
    CommandItem,
    CommandList,
    CommandSeparator,
    CommandShortcut,
    CommandTrigger,
    DialogClose,
    DialogContent,
    DialogDescription,
    DialogFooter,
    DialogHeader,
    DialogRoot,
    DialogTitle,
    DialogTrigger,
    active_chord_prefix,
    dark,
} from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

export component Main() {
    state cmd_open: Bool = false
    state cmd_query: String = ""
    state dlg_open: Bool = false
    state picked: String = "None"
    col(
        w: 840dp,
        h: 560dp,
        pad: 24dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: dark) {
        provide active_chord_prefix: "Primary+K"
        row(w: 100%, align_y: .center, distribute: .space_between, gap: 12dp) {
            text(f"Picked: {picked}", key: "picked_status", selectable: false)
            row(gap: 10dp) {
                CommandDialog(
                    key: "modal_cmd",
                    open <=> cmd_open,
                    query <=> cmd_query,
                    title: "Workspace Command Palette",
                    description: "Run actions or inspect nested CardRoot.",
                ) {
                    on dismiss => set cmd_open = false
                    fill trigger {
                        CommandTrigger(attached: true) {
                            Button(
                                key: "open_cmd_btn",
                                label: "Open CommandDialog",
                                variant: .Solid,
                                size: .Sm,
                            )
                        }
                    }
                    CommandInput(
                        key: "modal_cmd_input",
                        query <=> cmd_query,
                        placeholder: "Type a command or search...",
                    )
                    CommandList(max_height: 220dp) {
                        CommandGroup(heading: "Deployments") {
                            CommandItem(
                                key: "modal_item_deploy",
                                value: "deploy_prod",
                                label: "Deploy Production",
                                icon: $Icons.play,
                                keywords: "release ship",
                            ) {
                                on select(key) => {
                                    set picked = key
                                    set cmd_open = false
                                }
                                CommandShortcut(strokes: ["Primary+K", "Primary+D"])
                            }
                            CommandItem(
                                key: "modal_item_rollback",
                                value: "rollback",
                                label: "Rollback Snapshot",
                                icon: $Icons.refresh,
                            ) {
                                on select(key) => {
                                    set picked = key
                                    set cmd_open = false
                                }
                                CommandShortcut(strokes: ["Primary+K", "Primary+R"])
                            }
                        }
                        CommandSeparator(key: "modal_sep")
                        CommandGroup(heading: "Workspace") {
                            CommandItem(
                                key: "modal_item_settings",
                                value: "settings",
                                label: "Workspace Settings",
                                icon: $Icons.settings,
                                keywords: "preferences config",
                            ) {
                                on select(key) => {
                                    set picked = key
                                    set cmd_open = false
                                }
                                CommandShortcut(chord: "Primary+,")
                            }
                        }
                        CommandEmpty(label: "No commands found.")
                    }
                    col(w: 100%, pad_x: 12dp, pad_bottom: 12dp) {
                        CardRoot(key: "nested_card_in_cmd", size: .Sm) {
                            CardHeader() {
                                fill action {
                                    CardAction() {
                                        Badge(label: "Chord Active", tone: .Info)
                                    }
                                }
                                CardTitle(title: "Zero Part Collision")
                                CardDescription(
                                    description: "CardRoot safely nests inside CommandDialog via card_* Mod parts.",
                                )
                            }
                        }
                    }
                    CommandFooter(hint: "Up/Down Navigate · Enter Run · Esc Close")
                }
                DialogRoot(key: "host_dialog", open <=> dlg_open) {
                    DialogTrigger(attached: true) {
                        Button(
                            key: "open_host_dlg_btn",
                            label: "Open Dialog with Card",
                            variant: .Outline,
                            size: .Sm,
                        )
                    }
                    DialogContent(key: "host_dialog_content") {
                        DialogHeader() {
                            DialogTitle(key: "host_dialog_title", title: "Review Changes")
                            DialogDescription(
                                key: "host_dialog_desc",
                                description: "Verify CardRoot inside DialogContent does not hijack overlay parts.",
                            )
                        }
                        CardRoot(key: "nested_card_in_dialog", size: .Sm) {
                            CardHeader() {
                                CardTitle(title: "Nested Card Title")
                                CardDescription(description: "Nested card description")
                            }
                            CardContent() {
                                text("Card body safely scoped to card_content.", selectable: false)
                            }
                            CardFooter() {
                                Badge(label: "Scoped")
                            }
                        }
                        DialogFooter() {
                            DialogClose(label: "Done")
                        }
                    }
                }
            }
        }
        CardRoot(key: "backdrop_card") {
            CardHeader() {
                CardTitle(title: "Command Palette Preview")
                CardDescription(
                    description: "Modal CommandDialog renders over this card with scrim and focus trap.",
                )
            }
            CardContent() {
                text("Click 'Open CommandDialog' to inspect the modal palette.", selectable: false)
            }
        }
    }
}
"#
    .to_owned()
}

fn mount_source(source: String, size: [u32; 2], direction: Direction) -> FretTester {
    let mut pack = RegistryFixture::read("app");
    pack.replace("p84-wave-e1.fret", source);
    let mut store = DataStore::new();
    if direction == Direction::Rtl {
        set_fixture_locale(&mut store, Direction::Rtl);
    }
    let env = SurfaceEnvironment::new(
        ViewportMetrics::new([size[0] as f32, size[1] as f32]),
        1.0,
        1.0,
    );
    let mut tester = FretTester::mount_with_options(
        pack.load("p84-wave-e1.fret"),
        "Main",
        (size[0] as f32, size[1] as f32),
        CONTROL_TAGS,
        store,
        MountOptions::default()
            .with(|options| options.environment = EnvironmentScope::Initial(env)),
    )
    .expect("mount Plan 84 Wave E1 test scene");
    tester.set_environment(env);
    register_fonts(&mut tester, APP_FONTS);
    tester.pump(Duration::ZERO).unwrap();
    let _ = tester.pump_until_settled().unwrap();
    assert_eq!(tester.store.evaluation_faults(), Default::default());
    tester
}

fn capture_and_verify(
    ui: &FretTester,
    size: [u32; 2],
    capture_name: &str,
    context: &str,
) -> Capture {
    let mut capture = capture_gpu(ui, size).unwrap();
    for _ in 0..8 {
        if capture.stats.deferred_glyph_rasters == 0 {
            break;
        }
        capture = capture_gpu(ui, size).unwrap();
    }
    assert_eq!(
        capture.stats.deferred_glyph_rasters, 0,
        "{context}: glyph atlas still had deferred rasters after settling"
    );
    assert!(
        capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0,
        "{context}: expected non-empty GPU capture, got {:?}",
        capture.stats
    );
    assert!(
        ui.draw_list()
            .glyphs()
            .iter()
            .all(|glyph| glyph.key.glyph_id != 0),
        "{context}: contains missing glyph"
    );
    if let Some(dir) = std::env::var_os("FRET_P84_E1_CAPTURE_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        capture.image.save_png(&dir.join(capture_name)).unwrap();
    }
    capture
}

fn keyed(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing key `{key}`"))
}

fn click_node(ui: &mut FretTester, id: NodeId) {
    let rect = ui.tree.visual_bounds(id).unwrap();
    let pt = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    let _ = ui.pump_until_settled().unwrap();
}

fn assert_parked(ui: &mut FretTester, context: &str) {
    let _ = ui.pump_until_settled().unwrap();
    ui.tree.admit_anim_frame_requests(ui.root());
    let idle = ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(
        idle.wake(),
        WakeDemand::Parked,
        "{context}: settled scene must park; wake sources: {:?}",
        ui.tree
            .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns())
    );
    for _ in 0..4 {
        let frame = ui.pump(Duration::from_millis(16)).unwrap();
        assert_eq!(frame.wake(), WakeDemand::Parked);
        assert!(
            !frame.repainted(),
            "{context}: parked scene must not repaint"
        );
    }
}

fn text_node(ui: &FretTester, root: NodeId, label: Option<&str>) -> NodeId {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if let Some(text) = ui.tree.text_content(node)
            && label.is_none_or(|expected| text.as_str() == expected)
            && ui.tree.eligibility(node).is_painted()
        {
            return node;
        }
        pending.extend(ui.tree.children(node).iter().rev().copied());
    }
    panic!("missing painted text {label:?} below {root:?}");
}

fn pixels(capture: &Capture, bounds: Rect, inset: u32) -> Vec<[u8; 4]> {
    let [w, h] = capture.image.size();
    let left = bounds.x.ceil().max(0.) as u32 + inset;
    let top = bounds.y.ceil().max(0.) as u32 + inset;
    let right = ((bounds.x + bounds.width).floor() as u32)
        .min(w)
        .saturating_sub(inset);
    let bottom = ((bounds.y + bounds.height).floor() as u32)
        .min(h)
        .saturating_sub(inset);
    assert!(left < right && top < bottom, "empty sample {bounds:?}");
    (top..bottom)
        .flat_map(|y| (left..right).map(move |x| capture.image.pixel(x, y).unwrap()))
        .collect()
}

fn assert_ink(ui: &FretTester, capture: &Capture, node: NodeId, inset: u32, ratio: f32) {
    let bounds = ui.tree.visual_bounds(node).unwrap();
    let samples = pixels(capture, bounds, inset);
    // The most frequent pixel inside the leaf is its composited background,
    // including selection, keycap fill and any inherited surface treatment.
    let mut counts = std::collections::HashMap::new();
    for &pixel in &samples {
        *counts.entry(pixel).or_insert(0usize) += 1;
    }
    let bg = pixel_luminance(counts.into_iter().max_by_key(|&(_, n)| n).unwrap().0);
    let mut contrast = samples
        .into_iter()
        .map(|px| contrast_ratio(pixel_luminance(px), bg))
        .collect::<Vec<_>>();
    contrast.sort_unstable_by(|a, b| b.total_cmp(a));
    assert!(
        contrast[2] >= ratio,
        "{:?} at {bounds:?}: {:.2} < {ratio}",
        ui.tree.text_content(node),
        contrast[2]
    );
}

fn assert_border(ui: &FretTester, capture: &Capture, key: &str) {
    let bounds = ui.tree.visual_bounds(keyed(ui, key)).unwrap();
    let x = bounds.x.round() as u32;
    let y = (bounds.y + bounds.height * 0.5) as u32;
    for offset in 0..3 {
        let luma = |x| pixel_luminance(capture.image.pixel(x, y + offset).unwrap());
        let inside = contrast_ratio(luma(x), luma(x + 3));
        let outside = x
            .checked_sub(3)
            .map_or(0.0, |left| contrast_ratio(luma(x), luma(left)));
        let ratio = inside.max(outside);
        assert!(ratio >= 3., "{key} left edge {x},{y}: {ratio}");
    }
}

#[test]
fn compound_wave_e1_light_dark_high_contrast_gpu() {
    let mut bg_lumas = Vec::new();
    for (theme_import, theme_name, file_name, min_contrast) in [
        ("light", "light", "compound-wave-e1-light.png", 4.5),
        ("dark", "dark", "compound-wave-e1-dark.png", 4.5),
        (
            "high_contrast",
            "high_contrast",
            "compound-wave-e1-high-contrast.png",
            7.0,
        ),
    ] {
        let mut ui = mount_source(
            specimen_source(theme_import, theme_name, SPECIMEN_SIZE[0], SPECIMEN_SIZE[1]),
            SPECIMEN_SIZE,
            Direction::Ltr,
        );
        let capture = capture_and_verify(&ui, SPECIMEN_SIZE, file_name, theme_name);

        let bg_px = capture.image.pixel(4, 4).unwrap();
        bg_lumas.push((theme_name, pixel_luminance(bg_px)));

        for label in [
            "Release Pipeline",
            "Composable Card primitives with scoped card_* Mod parts.",
            "Recent Invoices",
            "Open File",
            "Save All",
            "Invoice",
            "INV-002",
            "A list of your recent workspace invoices.",
            "Composable TableViewport backed by headless::DataTable.",
        ] {
            assert_ink(
                &ui,
                &capture,
                text_node(&ui, ui.root(), Some(label)),
                0,
                min_contrast,
            );
        }
        let command = keyed(&ui, "cmd_open_file");
        for key in ["first", "second"] {
            let keycap = ui.tree.find_by_key(command, key).unwrap();
            assert_ink(&ui, &capture, text_node(&ui, keycap, None), 0, min_contrast);
        }
        if theme_name == "high_contrast" {
            for key in [
                "wave_e1_card_default",
                "wave_e1_static_table",
                "wave_e1_virtual_table",
            ] {
                assert_border(&ui, &capture, key);
            }
        }

        // Verify TableHead resize handle is 12dp wide and TableFooter / TableCaption are visible below body.
        let th_invoice = keyed(&ui, "th_invoice");
        let resize_handle = ui
            .tree
            .find_by_key(th_invoice, "data_table_resize")
            .expect("resizable TableHead must mount data_table_resize handle");
        let handle_bounds = ui.tree.bounds(resize_handle).unwrap();
        assert!(
            (handle_bounds.width - 12.0).abs() < 0.5,
            "{theme_name}: expected 12dp resize handle, got {handle_bounds:?}"
        );

        let footer_bounds = ui.tree.bounds(keyed(&ui, "wave_e1_table_footer")).unwrap();
        let caption_bounds = ui.tree.bounds(keyed(&ui, "wave_e1_table_caption")).unwrap();
        assert!(
            caption_bounds.y >= footer_bounds.y + footer_bounds.height - 0.5,
            "{theme_name}: TableCaption must sit cleanly below TableFooter: {footer_bounds:?} vs {caption_bounds:?}"
        );

        // Clear embedded CommandInput focus so text caret blink stops before checking Parked wake.
        ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
        assert_parked(&mut ui, theme_name);
    }

    // Light must be brighter than Dark.
    assert!(
        bg_lumas[0].1 > bg_lumas[1].1 + 0.5,
        "expected distinct light vs dark surface luminance: {bg_lumas:?}"
    );
}

#[test]
fn compound_wave_e1_command_dialog_attached_trigger_and_nested_card_gpu() {
    let mut ui = mount_source(dialog_and_nested_card_source(), DIALOG_SIZE, Direction::Ltr);

    let open_cmd_btn = ui
        .find_all(&Finder::Label("Open CommandDialog").and(Finder::Role(SemanticsRole::Button)))[0];
    click_node(&mut ui, open_cmd_btn);

    let modal_input = keyed(&ui, "modal_cmd_input");
    let modal_text_input = ui
        .tree
        .find_by_key(modal_input, "command_input")
        .expect("CommandInput must contain inner text_input");
    assert!(
        ui.tree.eligibility(modal_input).is_painted(),
        "clicking attached Button inside CommandTrigger must open CommandDialog"
    );
    assert_eq!(
        ui.tree.focused(),
        Some(modal_text_input),
        "opening CommandDialog must focus CommandInput's text_input"
    );

    // Nested CardRoot inside CommandDialog renders cleanly without hijacking modal content.
    let nested_card_cmd = keyed(&ui, "nested_card_in_cmd");
    assert!(ui.tree.eligibility(nested_card_cmd).is_painted());

    let capture = capture_and_verify(
        &ui,
        DIALOG_SIZE,
        "compound-wave-e1-command-dialog.png",
        "command_dialog",
    );
    assert_ink(
        &ui,
        &capture,
        text_node(&ui, nested_card_cmd, Some("Zero Part Collision")),
        0,
        4.5,
    );

    // Pressing Escape dismisses CommandDialog and returns focus to attached trigger Button.
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    let _ = ui.pump_until_settled().unwrap();
    let cmd_root = keyed(&ui, "modal_cmd");
    let cmd_content = ui
        .tree
        .find_by_key(cmd_root, "command_dialog_content")
        .expect("CommandDialog content node");
    let cmd_ctrl = ui.base.control(cmd_root).unwrap();
    let open_state = ui.base.collection(cmd_ctrl).unwrap().open_state(&ui.tree);
    assert!(
        !open_state.presented
            && ui.tree.layer_surface(cmd_content).is_none()
            && !ui.tree.eligibility(cmd_content).is_painted(),
        "Escape must close CommandDialog (open_state={open_state:?})"
    );
    assert_eq!(
        ui.tree.focused(),
        Some(open_cmd_btn),
        "closing CommandDialog must return focus to wrapped trigger Button"
    );

    // Open DialogRoot containing nested CardRoot and verify DialogContent's ARIA relations are NOT hijacked!
    let open_dlg_btn = ui
        .find_all(&Finder::Label("Open Dialog with Card").and(Finder::Role(SemanticsRole::Button)))
        [0];
    click_node(&mut ui, open_dlg_btn);
    let dlg_content = keyed(&ui, "host_dialog_content");
    let dlg_title = keyed(&ui, "host_dialog_title");
    let dlg_desc = keyed(&ui, "host_dialog_desc");
    let nested_card_dlg = keyed(&ui, "nested_card_in_dialog");
    assert!(ui.tree.eligibility(nested_card_dlg).is_painted());
    let sem = ui.tree.semantic_node(dlg_content).unwrap();
    assert_eq!(sem.role, SemanticsRole::Dialog);
    assert_eq!(sem.labelled_by, Some(dlg_title));
    assert_eq!(sem.described_by, Some(dlg_desc));

    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    let _ = ui.pump_until_settled().unwrap();
    assert_parked(&mut ui, "command_dialog_and_nested_card");
}

#[test]
fn compound_wave_e1_interactive_filtering_subpages_table_sort_and_zero_alloc() {
    let mut ui = mount_source(
        specimen_source("light", "light", SPECIMEN_SIZE[0], SPECIMEN_SIZE[1]),
        SPECIMEN_SIZE,
        Direction::Ltr,
    );

    let cmd_input = keyed(&ui, "wave_e1_command_input");
    let sep = keyed(&ui, "wave_e1_sep_between");
    let open_file = keyed(&ui, "cmd_open_file");
    let save_all = keyed(&ui, "cmd_save_all");
    let quick_help = keyed(&ui, "cmd_quick_help");

    // Unfiltered: both groups visible, sibling separator visible.
    assert!(ui.tree.eligibility(sep).is_painted());
    assert!(ui.tree.eligibility(open_file).is_painted());
    assert!(ui.tree.eligibility(save_all).is_painted());
    assert!(ui.tree.eligibility(quick_help).is_painted());

    // Type keyword "browse" (matches Open File via option_keywords) + always_visible Quick Reference in Actions.
    click_node(&mut ui, cmd_input);
    ui.dispatch(InputEvent::TextCommit("browse".into()));
    ui.pump(Duration::ZERO).unwrap();
    let _ = ui.pump_until_settled().unwrap();
    assert!(ui.tree.eligibility(open_file).is_painted());
    assert!(!ui.tree.eligibility(save_all).is_painted());
    assert!(ui.tree.eligibility(quick_help).is_painted());
    assert!(
        ui.tree.eligibility(sep).is_painted(),
        "separator remains visible between Navigation and Actions when both have a visible item"
    );

    // Narrow to unmatched token: Navigation group hides completely, only always_visible Quick Reference remains -> separator hides!
    ui.dispatch(InputEvent::TextCommit("zzz".into()));
    ui.pump(Duration::ZERO).unwrap();
    let _ = ui.pump_until_settled().unwrap();
    assert!(!ui.tree.eligibility(open_file).is_painted());
    assert!(ui.tree.eligibility(quick_help).is_painted());
    assert!(
        !ui.tree.eligibility(sep).is_painted(),
        "sibling CommandSeparator must auto-hide when preceding group is empty"
    );

    // Clear query (select all + backspace), enter "Switch Theme" sub-page, verify breadcrumb & back on Escape.
    for _ in 0..9 {
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Backspace, Modifiers::default()),
            repeat: false,
        });
    }
    ui.pump(Duration::ZERO).unwrap();
    let _ = ui.pump_until_settled().unwrap();
    assert!(ui.tree.eligibility(sep).is_painted());

    let theme_item = keyed(&ui, "cmd_theme_menu");
    click_node(&mut ui, theme_item);
    let theme_light = keyed(&ui, "cmd_theme_light");
    assert!(
        ui.tree.eligibility(theme_light).is_painted(),
        "clicking Switch Theme must enter Theme sub-page"
    );

    // Escape exits sub-page back to root commands.
    click_node(&mut ui, cmd_input);
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    let _ = ui.pump_until_settled().unwrap();
    assert!(
        ui.tree.find_by_key(ui.root(), "cmd_open_file").is_some(),
        "Escape on sub-page must emit back and return to root items"
    );

    // TableHead sorting toggles aria-sort and reorders rows.
    let th_invoice = keyed(&ui, "th_invoice");
    let invoice_sort_btn =
        ui.find_all(&Finder::Label("Invoice").and(Finder::Role(SemanticsRole::Button)))[0];
    let first_cell_text = |ui: &FretTester| -> String {
        let cell = keyed(ui, "first_inv_cell");
        ui.tree
            .children(cell)
            .iter()
            .find_map(|&n| ui.tree.text_content(n).map(TextContent::as_str))
            .unwrap_or("")
            .to_owned()
    };
    assert_eq!(first_cell_text(&ui), "INV-001");
    click_node(&mut ui, invoice_sort_btn);
    assert_eq!(first_cell_text(&ui), "INV-003");
    let col_header = ui
        .tree
        .children(th_invoice)
        .iter()
        .copied()
        .find(|&n| {
            ui.tree
                .authored_semantics(n)
                .is_some_and(|s| s.role == SemanticsRole::ColumnHeader)
        })
        .expect("resizable TableHead columnheader node");
    assert_eq!(
        ui.tree
            .authored_semantics(col_header)
            .and_then(|s| s.properties.as_ref())
            .and_then(|p| p.sort_direction),
        Some(SemanticSortDirection::Descending)
    );

    // Arrow navigation across sibling separator, then clear text caret focus and verify
    // WakeDemand::Parked + 0 B steady-state frame ticks & paint extraction.
    click_node(&mut ui, cmd_input);
    for dir in [NavDirection::Down, NavDirection::Down, NavDirection::Up] {
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Arrow(dir), Modifiers::default()),
            repeat: false,
        });
    }
    ui.pump(Duration::ZERO).unwrap();
    ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
    assert_parked(&mut ui, "wave_e1_interactive");

    let root = ui.root();
    let scale = ui.scale_factor();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    for _ in 0..2 {
        let _ = ui.tree.tick_animations(0.016);
        let (tree, text) = ui.tree_and_text_cache();
        extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
    }
    for tick in 0..6 {
        let (parked, alloc_count) = fret_test::measure_allocations(|| {
            let _ = ui.tree.tick_animations(0.016);
            let now_ns = ui.tree.frame_monotonic_ns();
            let tree_parked =
                ui.tree.surface_wake_demand(root, now_ns).demand() == WakeDemand::Parked;
            let timer_parked = ui
                .base
                .surface_timer_wake_demand(&ui.tree, root, now_ns)
                .demand()
                == WakeDemand::Parked;
            let (tree, text) = ui.tree_and_text_cache();
            extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
            tree_parked && timer_parked
        });
        assert!(
            parked,
            "wave_e1_interactive: woke unexpectedly on parked tick {tick}"
        );
        assert_eq!(
            alloc_count, 0,
            "wave_e1_interactive steady tick {tick} allocated {alloc_count} times (budget: 0)"
        );
    }
}

#[test]
fn compound_wave_e1_rtl_scaled_trigger_and_live_chord_pixels() {
    let source = r#"@fret(1)
import { AppTokens, Button, CommandDialog, CommandInput, CommandItem, CommandList, CommandRoot, CommandTrigger, CommandShortcut, active_chord_prefix, high_contrast } from "@fret_ui/app"
export component Main() {
    state pending: Bool = false
    col(w: 100%, h: 100%, gap: 24dp, pad: 24dp, bg: $AppTokens.surface.base) @theme(apply: high_contrast) {
        provide active_chord_prefix: pending ? "Primary+K" : null
        row(w: 100%, gap: 24dp, align_y: .center) {
            CommandDialog() {
                fill trigger { CommandTrigger(key: "danger", label: "Delete", variant: .Destructive) }
                CommandInput()
                CommandList() {}
            }
            CommandDialog() {
                fill trigger { CommandTrigger(key: "danger_icon", label: "Delete command", variant: .DestructiveSolid, size: .Icon) }
                CommandInput()
                CommandList() {}
            }
        }
        CommandRoot(w: 320dp, h: .fit) {
            CommandInput(placeholder: "Chord probe")
            CommandList(max_height: 80dp) {
                CommandItem(value: "open", label: "Open file") {
                    CommandShortcut(key: "shortcut", strokes: ["Primary+K", "Primary+O"])
                }
            }
        }
        Button(key: "toggle", label: "Toggle prefix") { on activate => set pending = !pending }
    }
}"#;
    let size = [760, 420];
    let mut previous_height = 0.;
    for (direction, scale, name) in [(Direction::Ltr, 1., "ltr"), (Direction::Rtl, 2., "rtl-2x")] {
        let mut ui = mount_source(source.into(), size, direction);
        ui.set_environment(SurfaceEnvironment::new(ui.viewport(), 1., 1.).with_font_scale(scale));
        ui.pump_until_settled().unwrap();
        let danger = keyed(&ui, "danger");
        let icon = keyed(&ui, "danger_icon");
        let label = text_node(&ui, danger, Some("Delete"));
        let label_bounds = ui.tree.visual_bounds(label).unwrap();
        let button_bounds = ui.tree.visual_bounds(danger).unwrap();
        let icon_bounds = ui.tree.visual_bounds(icon).unwrap();
        assert_eq!(button_bounds.x > icon_bounds.x, direction.is_rtl());
        assert!(
            label_bounds.height > previous_height && label_bounds.height <= button_bounds.height
        );
        previous_height = label_bounds.height;
        assert!((icon_bounds.width - icon_bounds.height).abs() < 1.);
        assert_eq!(
            ui.tree.semantic_node(icon).unwrap().label.as_deref(),
            Some("Delete command")
        );
        assert_eq!(ui.tree.children(icon).len(), 1);
        let before = capture_and_verify(&ui, size, &format!("compound-wave-e1-{name}.png"), name);
        assert_ink(&ui, &before, label, 0, 7.);
        assert_ink(&ui, &before, icon, 6, 7.);
        let caps = ["first", "second"].map(|k| ui.tree.visual_bounds(keyed(&ui, k)).unwrap());
        assert!(caps[0].x < caps[1].x);
        let toggle = keyed(&ui, "toggle");
        click_node(&mut ui, toggle);
        let after = capture_and_verify(
            &ui,
            size,
            &format!("compound-wave-e1-{name}-prefix.png"),
            name,
        );
        let changes = caps.map(|bounds| {
            pixels(&before, bounds, 1)
                .iter()
                .zip(pixels(&after, bounds, 1))
                .filter(|(a, b)| **a != *b)
                .count()
        });
        assert!(
            changes[0] > 20 && changes[1] == 0,
            "changed pixels: {changes:?}"
        );
        click_node(&mut ui, toggle);
        let restored = capture_and_verify(
            &ui,
            size,
            &format!("compound-wave-e1-{name}-restored.png"),
            name,
        );
        assert_eq!(pixels(&before, caps[0], 1), pixels(&restored, caps[0], 1));
    }
}
