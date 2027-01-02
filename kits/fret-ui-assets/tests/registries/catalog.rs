use std::{collections::BTreeSet, time::Duration};

use fret_core::semantics::SemanticsRole;
use fret_data::{DataStore, UiBlueprint, UiValue};
use fret_render::Color;
use fret_syntax::{
    SyntaxKind,
    ast::{self, AstNode},
};
use fret_test::{Finder, FretTester};

use crate::{
    craft_harness::record,
    fixtures::{
        RegistryFixture, keyed, mount_registry_blueprint, mount_registry_fixture, set_list, tags,
        text,
    },
    gallery::{APP_SIZE, app_menu_item, gallery_section, mount_gallery, revision},
    package_fixtures,
    palette::schema_fields,
};

const TOKENS: [&str; 36] = [
    "surface.base",
    "surface.raised",
    "surface.elevated",
    "surface.overlay",
    "surface.input",
    "text.primary",
    "text.secondary",
    "text.muted",
    "text.disabled",
    "text.on_accent",
    "accent.primary",
    "accent.hover",
    "accent.active",
    "accent.subtle",
    "border.subtle",
    "border.default",
    "border.strong",
    "border.focus",
    "status.info",
    "status.success",
    "status.warning",
    "status.danger",
    "space.xs",
    "space.sm",
    "space.md",
    "space.lg",
    "space.xl",
    "radius.sm",
    "radius.md",
    "radius.lg",
    "radius.pill",
    "font.ui",
    "font.mono",
    "font.size_sm",
    "font.size_md",
    "font.size_lg",
];
const APP_FILES: &[&str] = &[
    "button",
    "badge",
    "card",
    "field",
    "checkbox",
    "switch",
    "slider",
    "scroll_area",
    "select",
    "dialog",
    "popover",
    "tooltip",
    "menu",
    "tabs",
    "accordion",
    "toast",
    "command_palette",
    "data_table",
    "data_grid",
    "overlay_motion",
    "separator",
    "text_area",
    "password_input",
    "pin_input",
    "segmented_control",
    "radio_group",
    "combobox",
    "search_input",
    "progress",
    "alert",
    "empty_state",
    "kbd",
    "app_sidebar",
    "adaptive_shell",
    "workspace_tabs",
    "resizable",
    "tag",
    "confirm_dialog",
    "avatar",
    "breadcrumb",
    "button_group",
    "checkbox_group",
    "edge_overlays",
    "fieldset",
    "form",
    "pagination",
    "skeleton",
    "toggle",
    "toolbar",
    "carousel",
    "sortable",
    "file_dropzone",
    "stepper",
    "calendar",
    "date_field",
    "date_picker",
    "date_time_picker",
    "time_picker",
];
const STUDIO_FILES: [&str; 24] = [
    "inspector_section",
    "property_row",
    "scrub_number",
    "vec3_row",
    "vec_rows",
    "tree_outliner",
    "asset_grid",
    "log_console",
    "dock_tab_bar",
    "tool_strip",
    "status_bar",
    "context_menu",
    "menu_bar",
    "split_panel",
    "breadcrumb",
    "icon_button",
    "toggle_button",
    "color_picker_popover",
    "asset_picker_popover",
    "canvas_editors",
    "command_palette",
    "data_table",
    "node_graph",
    "timeline_editor",
];

#[test]
fn catalogs_parse_every_file_and_include_the_canonical_tokens() {
    for (kind, base, schema, required) in [
        ("app", "light", "AppTokens", APP_FILES),
        ("studio", "dark", "StudioTokens", STUDIO_FILES.as_slice()),
    ] {
        let pack = RegistryFixture::read(kind);
        for (file, (bytes, _)) in &pack.assets {
            let source = std::str::from_utf8(bytes).unwrap();
            let parsed = fret_syntax::parse(source);
            assert!(parsed.is_ok(), "{kind}/{file}: {:?}", parsed.diagnostics());
            let module = ast::Module::cast(parsed.root()).unwrap();
            if *file == format!("themes/{base}.fret") {
                let tokens = module.tokens().next().unwrap();
                assert_eq!(tokens.name().unwrap().syntax().text(), schema);
                let fields = schema_fields(&tokens);
                for token in TOKENS
                    .into_iter()
                    .chain(["status.info_tint", "shadow.overlay"])
                {
                    assert!(fields.contains_key(token), "{kind}/{file}: missing {token}");
                }
            }
            if file == "themes/density.fret" {
                assert_eq!(module.themes().count(), 4);
            }
            if file.starts_with("components/") {
                for token in module
                    .syntax()
                    .descendants()
                    .filter_map(ast::Expr::cast)
                    .filter_map(|expr| ast::token(expr.syntax(), SyntaxKind::Color))
                {
                    // Transparent paint establishes an empty resting layer for state changes.
                    let color = Color::from_hex(token.text()).unwrap();
                    assert_eq!(
                        color.a,
                        0.0,
                        "{kind}/{file}: unthemed color {}",
                        token.text()
                    );
                }
            }
        }
        let catalog =
            package_fixtures::project(&format!("@fret_ui/{kind}/src/index.fret"), |_| None);
        package_fixtures::blueprint(&catalog)
            .compile(&tags())
            .unwrap();
        for name in required {
            let uri = format!("@fret_ui/{kind}/src/components/{name}.fret");
            assert!(
                catalog
                    .source_file_ids()
                    .any(|(_, source)| source.uri() == uri),
                "{uri} is missing from the catalog"
            );
        }
        let uris: Vec<String> = pack
            .assets
            .keys()
            .filter(|file| !file.starts_with("stories/"))
            .map(|file| format!("@fret_ui/{kind}/src/{file}"))
            .collect();
        let all_tags = tags();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map_or(4, |count| count.get().min(8))
            .min(uris.len().max(1));
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let pack = &pack;
                let uris = &uris;
                let all_tags = &all_tags;
                let next = &next;
                scope.spawn(move || {
                    while let Some(uri) = {
                        let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        uris.get(idx)
                    } {
                        pack.load(uri)
                            .compile(all_tags)
                            .unwrap_or_else(|error| panic!("{uri}: {error}"));
                    }
                });
            }
        });
    }
}

pub(super) fn live_component_sources<'a>(
    pack: &RegistryFixture,
    tester: &FretTester,
    blueprint: &'a UiBlueprint,
) -> BTreeSet<&'a str> {
    let mounted = tester.mounted().unwrap();
    mounted
        .live_nodes()
        .filter_map(|node| {
            let span = mounted.source_span(node)?;
            let source = blueprint.source_snapshot(span.file_id)?;
            pack.relative(source.uri()?.as_str())
        })
        .collect()
}

fn live_component_names<'a>(
    pack: &RegistryFixture,
    tester: &FretTester,
    blueprint: &'a UiBlueprint,
) -> BTreeSet<(&'a str, &'a str)> {
    let mounted = tester.mounted().unwrap();
    let spans: Vec<_> = mounted
        .live_nodes()
        .filter_map(|node| mounted.source_span(node))
        .collect();
    blueprint
        .declarations("component")
        .filter(|component| component.visibility() == fret_data::asset::Visibility::Public)
        .filter_map(|component| {
            let declaration = component.span();
            let uri = blueprint.source_snapshot(declaration.file_id)?.uri()?;
            let path = pack.relative(uri.as_str())?;
            if !path.starts_with("components/") {
                return None;
            }
            let live = spans.iter().any(|span| {
                span.file_id == declaration.file_id
                    && span.start >= declaration.start
                    && span.start + span.len <= declaration.start + declaration.len
            });
            live.then(|| {
                (
                    path,
                    component.arg(0).and_then(|entry| entry.as_str()).unwrap(),
                )
            })
        })
        .collect()
}

pub(super) fn all_components_are_live<'a>(
    components: impl Iterator<Item = &'a str>,
    active_sources: &BTreeSet<&str>,
) {
    let missing: Vec<_> = components
        .filter(|uri| {
            uri.starts_with("components/")
                && *uri != "components/chrome.fret"
                && *uri != "components/overlay_motion.fret"
                && *uri != "components/outliner_row.fret"
        })
        .filter(|uri| !active_sources.contains(uri))
        .collect();
    assert!(missing.is_empty(), "no live nodes for {missing:?}");
}

#[test]
fn app_components_are_live_across_gallery_pages_and_catalog_fixture() {
    let size = [APP_SIZE[0], 1280];
    let mut pack = RegistryFixture::read("app");
    let gallery = revision(&mut pack, "light", size, false);
    let mut ui = mount_gallery(gallery.clone(), size, false);
    let section = gallery_section(&ui);
    let mut sources = BTreeSet::new();
    let mut components = BTreeSet::new();
    for page in 1u64..=3 {
        assert!(ui.store.commit_local_value(section, page.into()).is_some());
        ui.pump(Duration::ZERO).unwrap();
        if page == 2 {
            let switch =
                Finder::Label("Show transfer activity").and(Finder::Role(SemanticsRole::Switch));
            let [node] = switch.find(&ui.snapshot()).try_into().unwrap();
            let _ = ui.tree.scroll_into_view(ui.root(), node);
            ui.pump(Duration::ZERO).unwrap();
            ui.click(&switch, true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
        }
        sources.extend(live_component_sources(&pack, &ui, &gallery));
        components.extend(live_component_names(&pack, &ui, &gallery));
    }
    pack.replace(
        "app-live.fret",
        include_str!("../fixtures/app_live.fret").into(),
    );
    let fixture = pack.load("app-live.fret");
    let mut store = DataStore::new();
    let entries = [(1u64, "Draft"), (2u64, "Final")];
    set_list(&mut store, "initial_range", [20.0.into(), 80.0.into()]);
    set_list(&mut store, "initial_exports", []);
    set_list(
        &mut store,
        "choices",
        entries.map(|(id, label)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("disabled", false.into()),
            ])
        }),
    );
    set_list(
        &mut store,
        "slides",
        entries.map(|(id, label)| record([("id", id.into()), ("label", text(label))])),
    );
    set_list(
        &mut store,
        "steps",
        entries.map(|(id, label)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("disabled", false.into()),
                ("completed", false.into()),
            ])
        }),
    );
    set_list(
        &mut store,
        "menu_items",
        entries.map(|(id, label)| app_menu_item(id, label, [])),
    );
    let mut ui = mount_registry_blueprint("app", "Fixture", fixture.clone(), (720.0, 640.0), store);
    ui.pump(Duration::ZERO).unwrap();
    sources.extend(live_component_sources(&pack, &ui, &fixture));
    components.extend(live_component_names(&pack, &ui, &fixture));
    // The coverage oracle uses the union of live components from every fixture.
    let stories = std::thread::scope(|scope| {
        let pack = &pack;
        let stories = [
            ("@fret_ui/stories/app/controls.fret", (720.0, 760.0)),
            ("@fret_ui/stories/src/app/list_detail.fret", (960.0, 640.0)),
            ("@fret_ui/stories/app/datetime.fret", (768.0, 440.0)),
            ("@fret_ui/stories/app/pin_input.fret", (560.0, 544.0)),
            ("@fret_ui/stories/app/tag_input.fret", (560.0, 420.0)),
            ("@fret_ui/stories/app/overlays.fret", (720.0, 760.0)),
            ("@fret_ui/stories/app/app_shell.fret", (900.0, 440.0)),
            (
                "@fret_ui/stories/app/compound_carousel.fret",
                (960.0, 760.0),
            ),
            ("@fret_ui/stories/app/compound_choices.fret", (920.0, 460.0)),
            ("@fret_ui/stories/app/compound_menus.fret", (920.0, 520.0)),
            (
                "@fret_ui/stories/app/compound_overlays.fret",
                (920.0, 480.0),
            ),
            (
                "@fret_ui/stories/app/compound_popovers.fret",
                (920.0, 480.0),
            ),
            (
                "@fret_ui/stories/app/compound_sortable.fret",
                (1040.0, 720.0),
            ),
            (
                "@fret_ui/stories/app/compound_disclosure_and_selection.fret",
                (980.0, 680.0),
            ),
            (
                "@fret_ui/stories/app/compound_command_and_table.fret",
                (1120.0, 820.0),
            ),
            (
                "@fret_ui/stories/app/compound_release_console.fret",
                (1120.0, 820.0),
            ),
        ]
        .map(|(uri, size)| scope.spawn(move || (pack.load(uri), size)));
        let standalone = (
            package_fixtures::fixture(
                r#"@fret(1)
import { DateField, KbdSequence, RadioGroup, ScrollArea, Tooltip, TooltipProvider, VirtualGrid, VirtualList, light } from "@fret_ui/app"

export component Story() {
    state selected: RowKey? = 1u64
    col @theme(apply: light) {
        RadioGroup(label: "Quality", selected <=> selected, items: [{ id: 1u64, label: "Draft" }])
        DateField(view: {
            value: null, separator: "-", invalid: true, error: "Enter a valid Gregorian date.",
            segments: [
                {key: "year", text: "2026", value: 2026, min: 1, max: 9999, step: 1, active: false},
                {key: "month", text: "02", value: 2, min: 1, max: 12, step: 1, active: false},
                {key: "day", text: "31", value: 31, min: 1, max: 31, step: 1, active: false}
            ]
        })
        ScrollArea(w: 120px, h: 80px) {
            fill { text("Scrollable content", h: 160px) }
        }
        VirtualGrid::<String>(adapter: null, label: "Available cells", h: 96dp) {
            fill cell(row: r, col: c) { text(f"{r}/{c}", selectable: false) }
        }
        VirtualList::<String>(adapter: null, label: "Dynamic virtual rows", empty: true, w: 120px, h: 80px)
        TooltipProvider(delay: 80ms, skip_delay: 220ms) {
            Tooltip(trigger_label: "Draft help", message: "Save an editable draft", show_arrow: true)
            Tooltip(trigger_label: "Final help", message: "Export a final copy", show_arrow: true)
        }
        KbdSequence(strokes: ["Primary+K", "Primary+S"], active_prefix: "Primary+K")
    }
}
"#,
            ),
            (720.0, 640.0),
        );
        stories
            .into_iter()
            .map(|story| story.join().unwrap())
            .chain([standalone])
            .collect::<Vec<_>>()
    });
    for (blueprint, size) in &stories {
        let mut ui =
            mount_registry_blueprint("app", "Story", blueprint.clone(), *size, DataStore::new());
        ui.pump(Duration::ZERO).unwrap();
        sources.extend(live_component_sources(&pack, &ui, blueprint));
        components.extend(live_component_names(&pack, &ui, blueprint));
    }
    all_components_are_live(pack.assets.keys().map(String::as_str), &sources);

    // Delegating components may own no node spans. Check their mounted roots by handle.
    let catalog = package_fixtures::fixture(
        r#"@fret(1)
import { AccordionContent, AccordionRoot, AccordionSection, AccordionTrigger, Alert, AlertDialog, Avatar, AvatarGroup, AvatarGroupCount, AvatarRoot, Breadcrumb, Button, ButtonGroup, ButtonGroupSeparator, ButtonGroupText, Card, CheckboxGroup, Collapsible, ComboboxEmpty, ComboboxGroup, ComboboxItem, ComboboxLabel, ComboboxSeparator, CommandGroup, CommandOption, CommandSeparator, ConfirmDialog, ContextMenu, ContextMenuCheckboxItem, ContextMenuContent, ContextMenuGroup, ContextMenuItem, ContextMenuLabel, ContextMenuRadioGroup, ContextMenuRadioItem, ContextMenuSeparator, ContextMenuShortcut, ContextMenuSub, ContextMenuSubContent, ContextMenuSubTrigger, DialogClose, DialogContent, Drawer, DrawerClose, DrawerContent, DrawerDescription, DrawerFooter, DrawerHandle, DrawerHeader, DrawerTitle, DrawerTrigger, DropdownMenuArrow, DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuLabel, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuRoot, DropdownMenuSeparator, DropdownMenuShortcut, DropdownMenuSub, DropdownMenuSubContent, DropdownMenuSubTrigger, DropdownMenuTrigger, Empty, EmptyState, FieldError, HoldButton, HoverCard, HoverCardArrow, HoverCardTrigger, IconButton, InputGroupButton, KbdSequence, Menu, NumberField, Pagination, PaginationContent, PaginationItem, PaginationLink, PaginationNext, PaginationPrevious, PaginationRoot, PinInput, Popover, PopoverArrow, Progress, ProgressIndicator, ProgressLabel, ProgressRoot, ProgressTrack, ProgressValue, RadioGroup, RadioGroupIndicator, RadioGroupItem, RadioGroupRoot, RangeSlider, SecretPinInput, SegmentedControl, SegmentedControlItem, SegmentedControlRoot, Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectRoot, SelectSeparator, SelectTrigger, Sheet, SheetClose, SheetContent, SheetDescription, SheetFooter, SheetHeader, SheetTitle, SheetTrigger, Submenu, Tag, TagDismiss, TextArea, TooltipArrow, TooltipContent, TooltipTrigger, light } from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

export component Story() {
    state secret: String = ""
    state limits: List<Number> = [20.0, 80.0]
    state acc_open: String? = "a"
    state col_open: Bool = true
    state overlay_open: Bool = false
    state choice: RowKey? = 1u64
    state dm_open: Bool = false
    state select_open: Bool? = true
    state page: Int = 2
    col(w: 640px, gap: 8px) @theme(apply: light) {
        HoldButton(label: "Hold to export")
        Button &button_facade(label: "Save")
        Card &card_facade(title: "Overview") {
            text("Card body", selectable: false)
        }
        Alert &alert_facade(title: "Heads up")
        Avatar &avatar_facade(label: "Ada Lovelace", initials: "AL")
        EmptyState &empty_state_facade(title: "No artifacts")
        TextArea &text_area_facade(label: "Notes")
        CheckboxGroup &checkbox_group_facade(items: [{ id: 1u64, label: "Security" }])
        KbdSequence &kbd_sequence_facade(strokes: ["Primary+K", "Primary+S"])
        ButtonGroup(attached: true) {
            ButtonGroupText &button_group_text(label: "Branch")
            ButtonGroupSeparator &button_group_sep()
        }
        AvatarGroup() {
            AvatarRoot(label: "Ada")
            AvatarGroupCount &avatar_group_count(count: 3)
        }
        Tag(label: "Draft") {
            fill dismiss { TagDismiss &tag_dismiss(label: "Remove Draft") }
        }
        ProgressRoot &progress_root(value: 60.0) {
            row(w: 100%, gap: 8dp) {
                ProgressLabel &progress_label(label: "Build")
                ProgressValue &progress_value()
            }
            ProgressTrack &progress_track() {
                ProgressIndicator &progress_indicator()
            }
        }
        IconButton &close(icon: $Icons.close, a11y_label: "Close")
        Empty &empty(title: "No exports")
        field { text_input @wire(headless::Field::Input)
            FieldError &field_error(message: "Subdomain is required.")
        }
        InputGroupButton &input_group_button(label: "Reset")
        Breadcrumb &breadcrumb_facade(items: [{ id: 1u64, label: "Home" }, { id: 2u64, label: "Docs" }])
        Pagination &pagination_facade(page <=> page, page_count: 5)
        PaginationRoot() {
            PaginationContent() {
                PaginationItem() { PaginationPrevious &pagination_previous() }
                PaginationItem() { PaginationLink &pagination_link(label: "2", active: true) }
                PaginationItem() { PaginationNext &pagination_next() }
            }
        }
        NumberField &number(label: "Retries", value: 2)
        PinInput &pin(label: "Code")
        SecretPinInput &secret_pin(value <=> secret, label: "Private code")
        Progress &progress(label: "Export progress", value: 40)
        RangeSlider &range(label: "Export range", value <=> limits)
        Select &select(label: "Format", items: ["PNG", "JPEG"], value: "PNG")
        SelectRoot::<String> &select_root(label: "Region", value: "us", open <=> select_open) {
            SelectTrigger(label: "Region")
            SelectContent(label: "Region", grouped: true) {
                SelectGroup(heading: "Americas", show_separator: false) {
                    SelectItem::<String>(value: "us", label: "US")
                }
                SelectGroup(show_separator: false) {
                    SelectSeparator &select_sep()
                    SelectLabel &select_label(label: "Europe")
                    SelectItem::<String> &select_item(value: "eu", label: "EU")
                }
            }
        }
        AccordionRoot::<String>(expanded <=> acc_open, reveal_duration: 0ms) {
            AccordionSection &acc_section(value: "a") {
                AccordionTrigger &acc_trigger(label: "Details")
                AccordionContent &acc_content() {
                    text("Section body", selectable: false)
                }
            }
        }
        Collapsible &collapsible(open <=> col_open, reveal_duration: 0ms, label: "More") {
            text("Collapsible body", selectable: false)
        }
        ConfirmDialog &confirm_dialog(open <=> overlay_open)
        AlertDialog &alert_dialog(open <=> overlay_open)
        dialog(open: true, modal: false) {
            DialogContent &dialog_content(w: 320dp, h: 120dp) {
                text("Dialog body", selectable: false)
                DialogClose &dialog_close(label: "Close")
            }
        }
        Sheet &sheet(open <=> overlay_open)
        Drawer &drawer(open <=> overlay_open)
        Menu &menu(items: [{ id: 1u64, label: "Copy" }])
        ContextMenu &context_menu(items: [{ id: 1u64, label: "Paste" }])
        Popover &popover(title: "Share")
        HoverCard &hover_card(title: "Preview")
        tooltip(open: true) {
            TooltipTrigger &tooltip_trigger(label: "Help")
            TooltipContent &tooltip_content(message: "Tip")
        }
        RadioGroup &radio_group(label: "Quality", selected <=> choice, items: [{ id: 1u64, label: "Draft" }])
        RadioGroupRoot::<RowKey>(label: "Preset", selected <=> choice) {
            RadioGroupItem::<RowKey>(value: 1u64, label: "Standard") {
                fill indicator {
                    RadioGroupIndicator &radio_group_indicator()
                }
            }
        }
        SegmentedControl &segmented_control(selected <=> choice, items: [{ id: 1u64, label: "Day" }])
        SegmentedControlRoot::<RowKey> &segmented_control_root(value <=> choice) {
            SegmentedControlItem::<RowKey>(value: 1u64, label: "Day")
        }
        DropdownMenuRoot &dm_root(open <=> dm_open) {
            DropdownMenuTrigger(label: "Actions")
            DropdownMenuContent() {
                DropdownMenuItem(label: "Copy")
            }
        }
        Submenu &submenu(item: { id: 1u64, label: "Export", items: [{ id: 2u64, label: "PNG" }] })
        command_palette(open: true, presentation: .embedded, authored_results: true) {
            col(w: 320dp, h: .fit) @wire(headless::CommandPalette::Content) {
                text_input @wire(headless::CommandPalette::Input)
                col(w: 100%, h: .fit) @wire(headless::CommandPalette::Results) {
                    CommandGroup &command_group(heading: "Actions") {
                        CommandOption(item: { id: 1u64, label: "Export PNG" })
                    }
                    CommandSeparator &command_sep()
                    CommandGroup(heading: "View") {
                        CommandOption(item: { id: 2u64, label: "Toggle grid" })
                    }
                }
            }
        }
        combobox(open: true, w: 240dp) {
            text_input(w: 240dp, h: 32dp) @wire(headless::Combobox::Input)
            col(w: 240dp, h: .fit) @wire(headless::Combobox::Content) {
                ComboboxGroup(show_separator: false) {
                    ComboboxLabel(label: "Recent")
                    ComboboxItem(value: "svg", label: "SVG")
                }
                ComboboxGroup &combo_group(show_separator: false) {
                    ComboboxSeparator &combo_sep()
                    ComboboxLabel &combo_label(label: "Formats")
                    ComboboxItem &combo_item(value: "png", label: "PNG")
                }
            }
        }
        combobox(open: true, w: 240dp) {
            text_input(w: 240dp, h: 32dp) @wire(headless::Combobox::Input)
            col(w: 240dp, h: .fit) @wire(headless::Combobox::Content) {
                ComboboxEmpty &combo_empty()
            }
        }
        sheet(open: true, modal: false) {
            col(w: 100%, gap: 8px) {
                SheetTrigger &sheet_trigger(label: "Inspect")
                SheetContent &sheet_content(w: 320dp, h: 180dp) {
                    SheetHeader &sheet_header() {
                        SheetTitle &sheet_title(title: "Inspector")
                        SheetDescription &sheet_desc(description: "Layer properties")
                    }
                    SheetFooter &sheet_footer() {
                        SheetClose &sheet_close(label: "Close")
                    }
                }
            }
        }
        drawer(open: true, modal: false) {
            col(w: 100%, gap: 8px) {
                DrawerTrigger &drawer_trigger(label: "Open drawer")
                DrawerContent &drawer_content(w: 320dp, h: 180dp) {
                    fill handle {
                        DrawerHandle &drawer_handle()
                    }
                    DrawerHeader &drawer_header() {
                        DrawerTitle &drawer_title(title: "Quick actions")
                        DrawerDescription &drawer_desc(description: "Review recent updates")
                    }
                    DrawerFooter &drawer_footer() {
                        DrawerClose &drawer_close(label: "Done")
                    }
                }
            }
        }
        row(w: 100%, gap: 8px) {
            popover(open: true) {
                button(w: 80dp, h: 28dp) @wire(headless::Popover::Trigger)
                col @wire(headless::Popover::Content) {
                    PopoverArrow &popover_arrow()
                }
            }
            tooltip(open: true) {
                button(w: 80dp, h: 28dp) @wire(headless::Tooltip::Trigger)
                col @wire(headless::Tooltip::Content) {
                    TooltipArrow &tooltip_arrow()
                }
            }
            hover_card(open: true) {
                HoverCardTrigger &hover_card_trigger(label: "Preview")
                col @wire(headless::HoverCard::Content) {
                    HoverCardArrow &hover_card_arrow()
                }
            }
            menu(open: true) {
                button(w: 80dp, h: 28dp) @wire(headless::Menu::Trigger)
                col @wire(headless::Menu::Content) {
                    DropdownMenuArrow &dropdown_menu_arrow()
                }
            }
        }
        col(w: 100%, gap: 8px) {
            menu(open: true) {
                button(w: 80dp, h: 28dp) @wire(headless::Menu::Trigger)
                DropdownMenuContent &dm_content() {
                    DropdownMenuLabel &dm_label(label: "Account")
                    DropdownMenuGroup &dm_group() {
                        DropdownMenuItem &dm_item(label: "Profile") {
                            DropdownMenuShortcut &dm_shortcut(chord: "Ctrl+P")
                        }
                        DropdownMenuCheckboxItem &dm_checkbox(label: "Autosave", default_checked: true)
                    }
                    DropdownMenuSeparator &dm_sep()
                    DropdownMenuRadioGroup &dm_radio_group(value: "top") {
                        DropdownMenuRadioItem &dm_radio_item(value: "top", label: "Top")
                    }
                    menu(open: true) @wire(headless::Menu::Entry) {
                        DropdownMenuSubTrigger &dm_sub_trigger(label: "Invite")
                        DropdownMenuSubContent &dm_sub_content() {
                            DropdownMenuItem(label: "Email")
                        }
                    }
                    DropdownMenuSub &dm_sub() {
                        DropdownMenuSubTrigger(label: "Share")
                        DropdownMenuSubContent() {
                            DropdownMenuItem(label: "Link")
                        }
                    }
                }
            }
            context_menu(open: true) {
                frame(w: 80dp, h: 28dp) @wire(headless::ContextMenu::Trigger)
                ContextMenuContent &cm_content() {
                    ContextMenuLabel &cm_label(label: "Actions")
                    ContextMenuGroup &cm_group() {
                        ContextMenuItem &cm_item(label: "Back") {
                            ContextMenuShortcut &cm_shortcut(chord: "Ctrl+[")
                        }
                        ContextMenuCheckboxItem &cm_checkbox(label: "Grid", default_checked: true)
                    }
                    ContextMenuSeparator &cm_sep()
                    ContextMenuRadioGroup &cm_radio_group(value: "a") {
                        ContextMenuRadioItem &cm_radio_item(value: "a", label: "Option A")
                    }
                    menu(open: true) @wire(headless::ContextMenu::Entry) {
                        ContextMenuSubTrigger &cm_sub_trigger(label: "More")
                        ContextMenuSubContent &cm_sub_content() {
                            ContextMenuItem(label: "Tools")
                        }
                    }
                    ContextMenuSub &cm_sub() {
                        ContextMenuSubTrigger(label: "Extra")
                        ContextMenuSubContent() {
                            ContextMenuItem(label: "More")
                        }
                    }
                }
            }
        }
    }
}
"#,
    );
    let mut ui = mount_registry_blueprint(
        "app",
        "Story",
        catalog.clone(),
        (720.0, 3600.0),
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    components.extend(live_component_names(&pack, &ui, &catalog));
    let mount = ui.mounted().unwrap();
    for (path, name, handle) in [
        (
            "components/command_palette.fret",
            "CommandGroup",
            "command_group",
        ),
        (
            "components/command_palette.fret",
            "CommandSeparator",
            "command_sep",
        ),
        ("components/combobox.fret", "ComboboxGroup", "combo_group"),
        ("components/combobox.fret", "ComboboxSeparator", "combo_sep"),
        ("components/combobox.fret", "ComboboxLabel", "combo_label"),
        ("components/combobox.fret", "ComboboxItem", "combo_item"),
        ("components/combobox.fret", "ComboboxEmpty", "combo_empty"),
        ("components/dialog.fret", "DialogClose", "dialog_close"),
        (
            "components/edge_overlays.fret",
            "DrawerHandle",
            "drawer_handle",
        ),
        (
            "components/radio_group.fret",
            "RadioGroupIndicator",
            "radio_group_indicator",
        ),
        ("components/select.fret", "SelectSeparator", "select_sep"),
        ("components/select.fret", "SelectLabel", "select_label"),
        ("components/select.fret", "SelectItem", "select_item"),
        (
            "components/tooltip.fret",
            "TooltipTrigger",
            "tooltip_trigger",
        ),
        (
            "components/tooltip.fret",
            "HoverCardTrigger",
            "hover_card_trigger",
        ),
        (
            "components/edge_overlays.fret",
            "SheetTrigger",
            "sheet_trigger",
        ),
        (
            "components/edge_overlays.fret",
            "SheetContent",
            "sheet_content",
        ),
        (
            "components/edge_overlays.fret",
            "SheetHeader",
            "sheet_header",
        ),
        ("components/edge_overlays.fret", "SheetTitle", "sheet_title"),
        (
            "components/edge_overlays.fret",
            "SheetDescription",
            "sheet_desc",
        ),
        (
            "components/edge_overlays.fret",
            "SheetFooter",
            "sheet_footer",
        ),
        ("components/edge_overlays.fret", "SheetClose", "sheet_close"),
        (
            "components/edge_overlays.fret",
            "DrawerTrigger",
            "drawer_trigger",
        ),
        (
            "components/edge_overlays.fret",
            "DrawerContent",
            "drawer_content",
        ),
        (
            "components/edge_overlays.fret",
            "DrawerHeader",
            "drawer_header",
        ),
        (
            "components/edge_overlays.fret",
            "DrawerTitle",
            "drawer_title",
        ),
        (
            "components/edge_overlays.fret",
            "DrawerDescription",
            "drawer_desc",
        ),
        (
            "components/edge_overlays.fret",
            "DrawerFooter",
            "drawer_footer",
        ),
        (
            "components/edge_overlays.fret",
            "DrawerClose",
            "drawer_close",
        ),
        ("components/button.fret", "IconButton", "close"),
        ("components/button.fret", "Button", "button_facade"),
        ("components/card.fret", "Card", "card_facade"),
        ("components/alert.fret", "Alert", "alert_facade"),
        ("components/avatar.fret", "Avatar", "avatar_facade"),
        (
            "components/empty_state.fret",
            "EmptyState",
            "empty_state_facade",
        ),
        ("components/text_area.fret", "TextArea", "text_area_facade"),
        (
            "components/checkbox_group.fret",
            "CheckboxGroup",
            "checkbox_group_facade",
        ),
        ("components/kbd.fret", "KbdSequence", "kbd_sequence_facade"),
        (
            "components/button_group.fret",
            "ButtonGroupText",
            "button_group_text",
        ),
        (
            "components/button_group.fret",
            "ButtonGroupSeparator",
            "button_group_sep",
        ),
        (
            "components/avatar.fret",
            "AvatarGroupCount",
            "avatar_group_count",
        ),
        ("components/tag.fret", "TagDismiss", "tag_dismiss"),
        ("components/progress.fret", "ProgressRoot", "progress_root"),
        (
            "components/progress.fret",
            "ProgressLabel",
            "progress_label",
        ),
        (
            "components/progress.fret",
            "ProgressValue",
            "progress_value",
        ),
        (
            "components/progress.fret",
            "ProgressTrack",
            "progress_track",
        ),
        (
            "components/progress.fret",
            "ProgressIndicator",
            "progress_indicator",
        ),
        ("components/empty_state.fret", "Empty", "empty"),
        ("components/field.fret", "FieldError", "field_error"),
        (
            "components/input_group.fret",
            "InputGroupButton",
            "input_group_button",
        ),
        (
            "components/breadcrumb.fret",
            "Breadcrumb",
            "breadcrumb_facade",
        ),
        (
            "components/pagination.fret",
            "Pagination",
            "pagination_facade",
        ),
        (
            "components/pagination.fret",
            "PaginationPrevious",
            "pagination_previous",
        ),
        (
            "components/pagination.fret",
            "PaginationLink",
            "pagination_link",
        ),
        (
            "components/pagination.fret",
            "PaginationNext",
            "pagination_next",
        ),
        ("components/number_field.fret", "NumberField", "number"),
        ("components/pin_input.fret", "PinInput", "pin"),
        ("components/pin_input.fret", "SecretPinInput", "secret_pin"),
        ("components/menu.fret", "Submenu", "submenu"),
        ("components/progress.fret", "Progress", "progress"),
        ("components/select.fret", "Select", "select"),
        ("components/select.fret", "SelectRoot", "select_root"),
        ("components/select.fret", "ChoiceRow", "select"),
        ("components/select.fret", "ChoiceRows", "select"),
        (
            "components/accordion.fret",
            "AccordionSection",
            "acc_section",
        ),
        (
            "components/accordion.fret",
            "AccordionTrigger",
            "acc_trigger",
        ),
        (
            "components/accordion.fret",
            "AccordionContent",
            "acc_content",
        ),
        ("components/accordion.fret", "Collapsible", "collapsible"),
        (
            "components/confirm_dialog.fret",
            "ConfirmDialog",
            "confirm_dialog",
        ),
        (
            "components/confirm_dialog.fret",
            "AlertDialog",
            "alert_dialog",
        ),
        ("components/dialog.fret", "DialogContent", "dialog_content"),
        ("components/edge_overlays.fret", "Sheet", "sheet"),
        ("components/edge_overlays.fret", "Drawer", "drawer"),
        ("components/menu.fret", "Menu", "menu"),
        (
            "components/context_menu.fret",
            "ContextMenu",
            "context_menu",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuRoot",
            "dm_root",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuCheckboxItem",
            "dm_checkbox",
        ),
        ("components/dropdown_menu.fret", "DropdownMenuSub", "dm_sub"),
        (
            "components/context_menu.fret",
            "ContextMenuCheckboxItem",
            "cm_checkbox",
        ),
        ("components/context_menu.fret", "ContextMenuSub", "cm_sub"),
        ("components/popover.fret", "Popover", "popover"),
        ("components/tooltip.fret", "HoverCard", "hover_card"),
        (
            "components/tooltip.fret",
            "TooltipContent",
            "tooltip_content",
        ),
        ("components/radio_group.fret", "RadioGroup", "radio_group"),
        (
            "components/segmented_control.fret",
            "SegmentedControl",
            "segmented_control",
        ),
        (
            "components/segmented_control.fret",
            "SegmentedControlRoot",
            "segmented_control_root",
        ),
        ("components/slider.fret", "RangeSlider", "range"),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuContent",
            "dm_content",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuGroup",
            "dm_group",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuLabel",
            "dm_label",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuItem",
            "dm_item",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuRadioGroup",
            "dm_radio_group",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuRadioItem",
            "dm_radio_item",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuSeparator",
            "dm_sep",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuShortcut",
            "dm_shortcut",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuSubTrigger",
            "dm_sub_trigger",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuSubContent",
            "dm_sub_content",
        ),
        (
            "components/context_menu.fret",
            "ContextMenuContent",
            "cm_content",
        ),
        (
            "components/context_menu.fret",
            "ContextMenuGroup",
            "cm_group",
        ),
        (
            "components/context_menu.fret",
            "ContextMenuLabel",
            "cm_label",
        ),
        ("components/context_menu.fret", "ContextMenuItem", "cm_item"),
        (
            "components/context_menu.fret",
            "ContextMenuRadioGroup",
            "cm_radio_group",
        ),
        (
            "components/context_menu.fret",
            "ContextMenuRadioItem",
            "cm_radio_item",
        ),
        (
            "components/context_menu.fret",
            "ContextMenuSeparator",
            "cm_sep",
        ),
        (
            "components/context_menu.fret",
            "ContextMenuShortcut",
            "cm_shortcut",
        ),
        (
            "components/context_menu.fret",
            "ContextMenuSubTrigger",
            "cm_sub_trigger",
        ),
        (
            "components/context_menu.fret",
            "ContextMenuSubContent",
            "cm_sub_content",
        ),
    ] {
        let root = mount
            .named_node(handle)
            .unwrap_or_else(|| panic!("missing live {name}"));
        assert!(ui.tree.eligibility(root).is_painted(), "{name} must paint");
        let bounds = ui.tree.bounds(root).unwrap();
        assert!(
            bounds.width > 0.0 && bounds.height > 0.0,
            "{name}: {bounds:?}"
        );
        components.insert((path, name));
    }

    // Delegating popup arrows reserve a 0x0 flow wrapper around their painted 10dp `popup_arrow`.
    for (path, name, handle) in [
        ("components/popover.fret", "PopoverArrow", "popover_arrow"),
        ("components/tooltip.fret", "TooltipArrow", "tooltip_arrow"),
        (
            "components/tooltip.fret",
            "HoverCardArrow",
            "hover_card_arrow",
        ),
        (
            "components/dropdown_menu.fret",
            "DropdownMenuArrow",
            "dropdown_menu_arrow",
        ),
    ] {
        let root = mount
            .named_node(handle)
            .unwrap_or_else(|| panic!("missing live {name}"));
        assert!(ui.tree.eligibility(root).is_painted(), "{name} must paint");
        let arrow = ui
            .tree
            .children(root)
            .iter()
            .copied()
            .find(|&child| ui.tree.key(child) == Some("popup_arrow"))
            .unwrap_or_else(|| panic!("missing popup_arrow child for {name}"));
        assert!(
            ui.tree.eligibility(arrow).is_painted(),
            "{name} arrow must paint"
        );
        let bounds = ui.tree.bounds(arrow).unwrap();
        assert!(
            bounds.width > 0.0 && bounds.height > 0.0,
            "{name}: {bounds:?}"
        );
        components.insert((path, name));
    }

    // Several exported components share a file, so also check that each is used.
    let missing: Vec<_> = fixture
        .declarations("component")
        .filter(|node| node.visibility() == fret_data::asset::Visibility::Public)
        .filter_map(|component| {
            let source = fixture.source_snapshot(component.span().file_id)?;
            let path = pack.relative(source.uri()?.as_str())?;
            let name = component.arg(0).and_then(|entry| entry.as_str()).unwrap();
            (path.starts_with("components/") && !components.contains(&(path, name)))
                .then_some((path, name))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "missing live App components: {missing:?}"
    );
}

#[test]
fn app_catalog_tokens_match_the_registry() {
    assert_registry_token_values("app");
}

pub(super) fn assert_registry_token_values(registry: &'static str) {
    use std::fmt::Write;

    let schema = match registry {
        "app" => "AppTokens",
        "studio" => "StudioTokens",
        _ => panic!("unknown registry {registry}"),
    };
    let probes: Vec<_> = TOKENS
        .iter()
        .map(|name| {
            let property = match name.split('.').next().unwrap() {
                "space" | "radius" => "w",
                "font" if name.starts_with("font.size_") => "font_size",
                "font" => "font_family",
                _ => "bg",
            };
            (name, property)
        })
        .collect();
    let mut body = String::new();
    for (name, property) in &probes {
        writeln!(
            body,
            "text(\"Probe\", key: \"{name}\", {property}: ${schema}.{name})"
        )
        .unwrap();
    }
    let tester = mount_registry_fixture(
        registry,
        "Fixture",
        format!(
            r#"@fret(1)
import {{ {schema} }} from "@fret_ui/{registry}/themes"
export component Fixture() {{
    col {{
        {body}
    }}
}}
"#
        ),
        (320.0, 480.0),
        DataStore::new(),
    );
    let mount = tester.mounted().unwrap();
    for (name, property) in probes {
        assert!(
            !matches!(
                mount.active_prop(&tester.store, keyed(&tester, name), property),
                None | Some(UiValue::Null)
            ),
            "{schema}.{name}"
        );
        assert!(tester.store.find_path(name).is_none(), "{schema}.{name}");
    }
}

#[test]
fn tool_shortcuts_use_canonical_platform_order_or_preserve_the_entire_chord() {
    for (source, desktop, mac) in [
        ("Primary+S", "Ctrl+S", "⌘S"),
        ("Shift+Primary+Z", "Ctrl+Shift+Z", "⇧⌘Z"),
        ("Primary+Shift+Z", "Ctrl+Shift+Z", "⇧⌘Z"),
        ("Ctrl+Alt+K", "Ctrl+Alt+K", "⌃⌥K"),
        ("", "", ""),
        ("Hyper+Primary+K", "Hyper+Primary+K", "Hyper+Primary+K"),
        ("Primary+Hyper+K", "Primary+Hyper+K", "Primary+Hyper+K"),
        ("primary+s", "Ctrl+S", "⌘S"),
        ("Shift+Alt+Ctrl+Primary+M", "Ctrl+Alt+Shift+M", "⌃⌥⇧⌘M"),
    ] {
        for (macos, expected) in [(false, desktop), (true, mac)] {
            assert_eq!(
                fret_ui_assets::format_tool_shortcut(source, macos),
                expected
            );
        }
    }
}

#[cfg(feature = "source")]
#[test]
fn borrowed_studio_app_accepts_host_catalog_and_native_shortcuts() {
    use fret_ui_assets::{BuiltinAssetProvider, format_tool_shortcut};
    assert_eq!(format_tool_shortcut("Primary+S", false), "Ctrl+S");
    assert_eq!(format_tool_shortcut("Primary+S", true), "⌘S");
    assert_eq!(format_tool_shortcut("Shift+Primary+P", true), "⇧⌘P");
    let manifest = r#"[package]
name="demo"
version="1.0.0"
role="app"
entry="src/main.fret"
[dependencies]
"@fret_ui/studio"={path="../fret-ui-studio"}
"#;
    let source = r#"@fret(1)
import { ToolStrip } from "@fret_ui/studio"
component HostPane() {
    col {
        studio_pane()
        ToolStrip()
    }
}
export component Main() { HostPane() }
"#;
    let provider = BuiltinAssetProvider::new();
    let mut catalog = tags();
    let error = provider
        .compile_app_with_tags(manifest, source, &catalog)
        .err()
        .expect("StudioPane must be registered");
    assert!(
        error.to_string().contains("E202") && error.to_string().contains("studio_pane"),
        "{error}"
    );
    catalog.push(fret_data::patch::CustomTagSpec::new("studio_pane", &[]));
    provider
        .compile_app_with_tags(manifest, source, &catalog)
        .unwrap();
}
