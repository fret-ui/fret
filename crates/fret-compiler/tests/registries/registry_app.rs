use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use crate::support::{Bundle, compile};
use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, PackageFs, blake3_64, compile_package,
    format_source,
};
use fret_loader::{
    BundleRole, EXTERN_FLAG_READONLY, OP_LOAD_EXTERN, OP_LOAD_PARAM, ROM_NODE_CLIP_X,
    ROM_NODE_CLIP_Y, ROM_NODE_COMPONENT, ROM_NODE_SECRET, RomRecordTag, SafeBytes, SectionKind,
    TY_STRING_ID, verify_flat_expr_dag_directory,
};
use fret_syntax::{
    SyntaxKind,
    ast::{AstNode, Module},
};

use crate::registry_support::{read_source, repo_root};

const APP: &str = "registries/fret-ui-app";
const ICONS: &str = "registries/fret-ui-icons";
const MODULES: &[&str] = &[
    "components/accordion.fret",
    "components/action_bar.fret",
    "components/action_sheet.fret",
    "components/adaptive_scaffold.fret",
    "components/adaptive_shell.fret",
    "components/alert.fret",
    "components/app_sidebar.fret",
    "components/avatar.fret",
    "components/badge.fret",
    "components/breadcrumb.fret",
    "components/button.fret",
    "components/button_group.fret",
    "components/calendar.fret",
    "components/callout.fret",
    "components/card.fret",
    "components/carousel.fret",
    "components/checkbox.fret",
    "components/checkbox_group.fret",
    "components/chip.fret",
    "components/chrome.fret",
    "components/code_block.fret",
    "components/combobox.fret",
    "components/command_palette.fret",
    "components/confirm_dialog.fret",
    "components/context_menu.fret",
    "components/data_grid.fret",
    "components/data_table.fret",
    "components/date_field.fret",
    "components/date_picker.fret",
    "components/date_time_picker.fret",
    "components/dialog.fret",
    "components/dropdown_menu.fret",
    "components/edge_overlays.fret",
    "components/empty_state.fret",
    "components/fab.fret",
    "components/field.fret",
    "components/field_group.fret",
    "components/fieldset.fret",
    "components/file_dropzone.fret",
    "components/form.fret",
    "components/input.fret",
    "components/input_group.fret",
    "components/kbd.fret",
    "components/list_row.fret",
    "components/menu.fret",
    "components/menu_shared.fret",
    "components/menubar.fret",
    "components/mobile_layout.fret",
    "components/mobile_navigation.fret",
    "components/nav_bar.fret",
    "components/navigation_menu.fret",
    "components/number_field.fret",
    "components/overlay_motion.fret",
    "components/page_header.fret",
    "components/pagination.fret",
    "components/password_input.fret",
    "components/pin_input.fret",
    "components/popover.fret",
    "components/popup_chrome.fret",
    "components/progress.fret",
    "components/radio_group.fret",
    "components/rating.fret",
    "components/resizable.fret",
    "components/scroll_area.fret",
    "components/search_input.fret",
    "components/segmented_control.fret",
    "components/select.fret",
    "components/separator.fret",
    "components/settings_row.fret",
    "components/skeleton.fret",
    "components/slider.fret",
    "components/sortable.fret",
    "components/status_indicator.fret",
    "components/stepper.fret",
    "components/summary.fret",
    "components/switch.fret",
    "components/tabs.fret",
    "components/tag.fret",
    "components/text_area.fret",
    "components/time_picker.fret",
    "components/toast.fret",
    "components/toggle.fret",
    "components/toolbar.fret",
    "components/tooltip.fret",
    "components/tree_view.fret",
    "components/virtual_grid.fret",
    "components/virtual_list.fret",
    "components/workspace_tabs.fret",
    "core.fret",
    "gallery.fret",
    "index.fret",
    "themes.fret",
    "themes/accent.fret",
    "themes/breakpoints.fret",
    "themes/comfortable.fret",
    "themes/dark.fret",
    "themes/high_contrast.fret",
    "themes/light.fret",
    "themes/pine_light.fret",
    "themes/radius.fret",
];

const APP_MANIFEST: &str = r#"
[package]
name = "registry_app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"#;

const APP_LINKED_MANIFEST: &str = r#"
[package]
name = "registry_app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"@fret_ui/icons" = { path = "../registries/fret-ui-icons" }
"#;

const APP_SOURCE: &str = r#"@fret(1)
import "@fret_ui/app"
import { Gallery } from "@fret_ui/app/gallery"
import { Icons } from "@fret_ui/icons"

extern password: String = "registry.password"
extern readonly choice_window: VirtualAdapter<ChoiceItem> = "registry.choices"
extern readonly table_window: VirtualAdapter<DataTableRow> = "registry.rows"
extern readonly command_window: VirtualAdapter<CommandOptionData> = "registry.commands"
extern command_query: String = "registry.command_query"
extern readonly command_matches: List<CommandOptionData> = "registry.command_matches"

const choices: List<ChoiceItem> = [{ id: 1, label: "First" }, { id: 2, label: "Second", disabled: true }, { id: 3, label: "Third" }]
const columns: List<DataTableColumn> = [{ id: 1, label: "File" }, { id: 2, label: "Format" }]
const rows: List<DataTableRow> = [{ id: 1, cells: [{ id: 1, label: "Preview.png" }, { id: 2, label: "PNG" }] }]
const date: DateFieldView = { value: "2026-12-10", separator: "/", segments: [{ key: "year", text: "2026", value: 2026, min: 1, max: 9999, step: 1, active: false }, { key: "month", text: "12", value: 12, min: 1, max: 12, step: 1, active: true }, { key: "day", text: "10", value: 10, min: 1, max: 31, step: 1, active: false }], invalid: false, error: null }
const calendar: CalendarView = { month: "2026-12", label: "December 2026", weekdays: [{ short: "Mon", full: "Monday" }, { short: "Tue", full: "Tuesday" }, { short: "Wed", full: "Wednesday" }, { short: "Thu", full: "Thursday" }, { short: "Fri", full: "Friday" }, { short: "Sat", full: "Saturday" }, { short: "Sun", full: "Sunday" }], rows: [{ key: "2026-12-07", cells: [{ date: "2026-12-10", column: 3, day: "10", label: "Thursday December 10", is_today: true, is_selected: true, is_focused: true }] }] }
const time: TimePickerView = { value: "09:30:00", text: "09:30", segments: [{ key: "hour", text: "09", value: 9, min: 0, max: 23, step: 1, active: true }, { key: "minute", text: "30", value: 30, min: 0, max: 59, step: 1, active: false }, { key: "second", text: "00", value: 0, min: 0, max: 59, step: 1, active: false }], slots: [{ time: "09:30:00", label: "09:30" }] }

export component RegistryApp(contrast: Bool = false) {
    state enabled: Bool = true
    state checked: Bool? = false
    state open: Bool = true
    state maybe_open: Bool? = true
    state selected: RowKey? = 1
    state required_choice: RowKey? = null
    state selected_text: String? = "First"
    state selected_many: List<RowKey> = [1]
    state text_value: String = "Draft"
    state autocomplete_key: RowKey = 1
    state amount: Number? = 8.0
    state level: Number = 50.0
    state rating: Number = 3.5
    state range: List<Number> = [20.0, 80.0]
    state page: Int = 1
    state render_quality: String? = "Balanced"
    state menu_items: List<MenuItem> = [{ id: 1, label: "File", items: [{ id: 2, label: "Export", items: [{ id: 3, label: "Formats", items: [{ id: 4, label: "PNG", kind: .Radio, group: "format", checked: true }] }] }] }, { id: 5, label: "Show grid", kind: .Checkbox, checked: false }, { id: 6, separator: true }, { id: 7, label: "Actions", kind: .Label }]
    let projected_many = selected_many
    let projected_single = selected
    col(w: 960dp, h: 100vh, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: [contrast ? high_contrast : dark, comfortable]) {
        scroll_view(w: 100%, h: 1fr, axis: .y) {
            col(w: 100%, h: .fit, gap: $AppTokens.space.md, pad: $AppTokens.space.md) {
                PageHeader(title: "Preferences")
                ListRow(title: "Appearance")
                FieldGroup(title: "Theme") {
                    SettingsRow(label: "Contrast") { Badge(label: "High") }
                }
                ActionBar() { Button(label: "Save") }
                Frame(title: "Appearance") { FramePanel() { text("Settings", selectable: false) } }
                CardFrame(title: "Card frame") {
                    Badge(label: "Ready", tone: .Success)
                    MetricTile(label: "Monthly payment", value: "USD 2038", detail: "30-year fixed")
                    ComparisonRow(label: "Austin", primary: "$425,000", secondary: "USD 2038")
                }
                CardRoot(size: .Sm) {
                    CardHeader(bordered: true) {
                        fill action { CardAction() { Badge(label: "Live") } }
                        CardTitle(title: "Card root")
                        CardDescription(description: "Compound card primitives")
                    }
                    CardContent() { text("Body", selectable: false) }
                    CardFooter(bordered: true) { Button(label: "Done", size: .Sm) }
                }
                Card(title: "Feedback") {
                    Alert(title: "Saved", description: "Changes are available", tone: .Info)
                    AlertRoot(tone: .Info) {
                        fill action { AlertAction() { Button(label: "Dismiss", variant: .Ghost, size: .Sm) } }
                        AlertTitle(title: "Saved")
                        AlertDescription(description: "Changes are available")
                    }
                    StatusIcon(tone: .Warning)
                    Avatar(label: "Reviewer", initials: "RV")
                    AvatarGroup(label: "Reviewers") {
                        AvatarRoot(label: "Ada Lovelace", size: .Sm) {
                            AvatarFallback(initials: "AL")
                            AvatarImage(texture: null)
                            AvatarBadge(tone: .Success)
                        }
                        AvatarGroupCount(count: 3)
                    }
                    Breadcrumb(items: choices, interactive: true)
                    BreadcrumbRoot(label: "Trail") {
                        BreadcrumbList() {
                            BreadcrumbItem() { BreadcrumbLink(label: "Home") }
                            BreadcrumbSeparator()
                            BreadcrumbItem() { BreadcrumbEllipsis() }
                            BreadcrumbSeparator()
                            BreadcrumbItem() { BreadcrumbPage(label: "Console") }
                        }
                    }
                    EmptyState(shortcut: "Ctrl+N")
                    Empty(title: "Empty list", compact: true)
                    EmptyRoot(compact: true, bordered: true) {
                        EmptyHeader() {
                            EmptyMedia(variant: .Icon, icon: $Icons.folder_open)
                            EmptyTitle(title: "No bundles")
                            EmptyDescription(description: "Create a release bundle.")
                        }
                        EmptyContent() { Button(label: "Create", size: .Sm) }
                    }
                    Tag(label: "Preview")
                    Kbd(label: "Ctrl+S")
                    KbdSequence(strokes: ["Primary+K", "Primary+S"], active_prefix: "Primary+K")
                    Skeleton(h: 24dp)
                    Separator(label: "Controls")
                }
                ButtonGroup() {
                    ButtonGroupText(label: "Action")
                    Button(label: "Apply", variant: .Solid) { override part trigger { when .focus_visible { outline: { width: 2px, offset: 2px, color: $AppTokens.border.focus } } } }
                    ButtonGroupSeparator()
                    HoldButton(label: "Confirm", hold_ms: 600)
                    IconButton(icon: $Icons.settings, a11y_label: "Settings")
                }
                Toolbar() {
                    Button(label: "New", variant: .Ghost) as part item = trigger
                    Toggle(checked <=> enabled, label: "Edit") as part item = trigger
                }
                Form(label: "Login and preferences", show_submit: true) {
                    on submit => set open = false
                    Field(label: "Account", required: true) { fill(invalid: invalid) { text_input(w: 100%, value <=> text_value, aria_invalid: invalid) } }
                    FieldRoot(label: "Domain", required: true) {
                        FieldLabel(label: "Domain", required: true)
                        FieldContent() {
                            InputGroup(direction: .ltr) {
                                InputGroupAddon(align: .InlineStart) { InputGroupText(label: "https://") }
                                InputGroupInput(value <=> text_value, placeholder: "workspace")
                                InputGroupAddon(align: .InlineEnd) { InputGroupButton(label: "Reset", size: .Xs) }
                            }
                            InputGroup(orientation: .Vertical) {
                                InputGroupTextarea(value <=> text_value, placeholder: "Release notes")
                            }
                            FieldDescription(description: "Preview host")
                            FieldError()
                        }
                    }
                    FieldSeparator(label: "Preferences")
                    InputGroup(prefix_text: "Path") { text_input(w: 1fr, value <=> text_value) }
                    Input(value <=> text_value, required: true, description: "Display name")
                    PasswordInput(value <=> password, show_submit: true) { on submit => set open = false }
                    PinInput(value <=> text_value, separator_at: 3)
                    SecretPinInput(value <=> password, length: 4)
                    TextArea(value <=> text_value, commit: "blur")
                    SearchInput(query <=> text_value, match_count: 2)
                    NumberField(value <=> amount, min: 1, max: 64, unit: "px")
                    Fieldset(label: "Preferences") {
                        Checkbox(checked <=> checked)
                        Switch(checked <=> enabled)
                        CheckboxGroup(items: choices, selected <=> selected_many, select_all_label: "Select all")
                        CheckboxGroupRoot::<RowKey>(value <=> selected_many, label: "Channels") {
                            CheckboxGroupSelectAll(label: "All channels")
                            CheckboxGroupItem(value: 1, label: "First")
                        }
                        RadioGroup(items: choices, selected <=> selected)
                        RadioGroupRoot::<RowKey>(selected <=> selected, label: "Delivery") {
                            RadioGroupLabel(label: "Delivery")
                            RadioGroupItem(value: 1, label: "Standard") {
                                fill indicator { RadioGroupIndicator() }
                            }
                        }
                        SegmentedControl(items: choices, selected <=> selected)
                        SegmentedControlRoot::<RowKey>(value <=> selected, label: "View") {
                            SegmentedControlItem(value: 1, label: "First")
                            SegmentedControlItem(value: 3, label: "Third")
                        }
                        ToggleGroup::<RowKey?>(items: choices, selected <=> selected)
                        ToggleGroupRoot::<RowKey?>(selected <=> selected, variant: .Outline) {
                            ToggleGroupItem(value: 1, label: "Bold")
                            ToggleGroupSeparator()
                            ToggleGroupItem(value: 2, label: "Italic")
                        }
                        ToggleGroup::<List<RowKey>>(items: choices, selected <=> selected_many, multiple: true)
                    }
                    Slider::<Number>(value <=> level, min: 25.0, max: 100.0)
                    RangeSlider(value <=> range, collision: .push)
                    Rating(value <=> rating, allow_half: true, allow_clear: true)
                    Select(options: choices, value <=> required_choice, open <=> maybe_open, required: true)
                    Select(items: ["First", "Second"], value <=> selected_text)
                    Select(virtualized: true, adapter: choice_window, value <=> selected)
                    SelectRoot::<RowKey>(value <=> selected) {
                        SelectTrigger() { SelectValue(placeholder: "Choose") }
                        SelectContent() {
                            SelectGroup(show_separator: false) {
                                SelectSeparator()
                                SelectLabel(label: "Frameworks")
                                SelectItem(value: 1, label: "Next.js")
                            }
                            SelectEmpty()
                        }
                    }
                    Combobox(items: choices, value <=> selected, open <=> maybe_open)
                    Combobox(virtualized: true, adapter: choice_window, value <=> selected)
                    ComboboxRoot::<RowKey>(value <=> selected, creatable: true) {
                        ComboboxInput(placeholder: "Search frameworks...", show_clear: true)
                        ComboboxContent() {
                            ComboboxList() {
                                ComboboxGroup(show_separator: false) {
                                    ComboboxSeparator()
                                    ComboboxLabel(label: "Frameworks")
                                    ComboboxItem(value: 1, label: "Next.js")
                                }
                                ComboboxEmpty()
                                ComboboxCreateItem()
                            }
                        }
                    }
                    Autocomplete(items: choices, value <=> text_value)
                    Autocomplete(items: choices, value <=> autocomplete_key)
                    TagInput(items: choices, value <=> selected_many)
                    FileDropzone(show_browse: true) { fill files { text("Preview.png", selectable: true) } }
                }
                Form() {
                    on submit => set open = false
                    fill submit { row(a11y_label: "Save") { text("Save", selectable: false) } }
                }
                ProgressBar(value: 37.0)
                Progress()
                Meter(value: 75.0, min: 0, max: 200, low: 35.0, high: 150.0, optimum: 72.0)
                MeterRoot(value: 82.0, min: 0, max: 100, low: 25.0, high: 80.0, optimum: 40.0) {
                    row(w: 100%, align_y: .center, gap: $AppTokens.space.sm) {
                        MeterLabel(label: "Storage")
                        MeterValue(show_status_cue: true)
                    }
                    MeterTrack() { MeterIndicator() }
                }
                Spinner(show_label: true)
                SparkBar(value: 32.0)
                CapacityMeter(value: 90.0)
                Tabs(items: [{ id: 1, label: "Overview", content: "Selected", closable: true }], selected <=> selected) {
                    on close(key) => { if key == selected { set selected = null } }
                }
                TabsRoot::<RowKey>(selected <=> selected, variant: .Underline) {
                    TabsScrollArea() {
                        TabsList() {
                            fill indicator { TabsIndicator() }
                            TabsTrigger(value: 1, label: "Overview", closable: true) {
                                fill close { TabsClose(value: 1, label: "Overview") }
                            }
                        }
                    }
                    TabsContent(value: 1) { text("Compound panel", selectable: true) }
                }
                Accordion::<RowKey?>(items: [{ id: 1, label: "Details" }])
                Accordion(items: [{ id: 1, label: "Details" }], expanded: projected_single)
                Accordion::<RowKey?>(items: [{ id: 1, label: "Details", content: "Content" }], expanded <=> selected)
                Accordion::<List<RowKey>>(items: [{ id: 1, label: "Details" }], expanded: projected_many, multiple: true)
                AccordionRoot::<String>(expanded <=> selected_text) {
                    AccordionSection(value: "First") {
                        AccordionTrigger(label: "Details")
                        AccordionContent() { text("Accordion body", selectable: true) }
                    }
                }
                Collapsible(open <=> open) { text("Details", selectable: true) }
                CollapsibleRoot(open <=> open) {
                    CollapsibleTrigger(label: "Details")
                    CollapsibleContent() { text("Collapsible body", selectable: true) }
                }
                Carousel(page <=> page, slides: [{ id: 1, label: "First slide" }, { id: 2, label: "Second slide" }], autoplay: 2.0)
                CarouselRoot(page <=> page, wrap: true, align: .center) {
                    CarouselContent() {
                        CarouselItem(key: 1) { text("First slide", selectable: false) }
                        CarouselItem(key: 2) { text("Second slide", selectable: false) }
                    }
                    CarouselPrevious()
                    CarouselNext()
                    CarouselDots() {
                        CarouselDot(key: 1, index: 1, label: "Slide 1")
                        CarouselDot(key: 2, index: 2, label: "Slide 2")
                    }
                    CarouselStatus()
                    CarouselAutoplayToggle()
                    CarouselThumb(key: 1, label: "Thumb 1") { text("1", selectable: false) }
                }
                SortableRoot::<String>(collision_detection: .ClosestCorners, displacement: .Transform) {
                    SortableList::<String>(value: "todo", label: "To Do") {
                        SortableItem::<String>(value: "task-1", label: "Task 1") {
                            SortableHandle()
                            text("Task 1", selectable: false)
                        }
                    }
                    SortableOverlay() { text("Dragging", selectable: false) }
                    SortableDropIndicator()
                }
                Stepper(steps: [{ id: 1, label: "Review", completed: true }, { id: 2, label: "Submit" }], current: selected)
                StepperRoot(label: "Pipeline") {
                    StepperItem(step: 1, completed: true) {
                        StepperTrigger(label: "Review") {
                            StepperIndicator()
                            StepperTitle(title: "Review")
                            StepperDescription(description: "Checks")
                        }
                    }
                    StepperSeparator(completed: true)
                    StepperItem(step: 2, active: true) {
                        StepperTrigger(label: "Submit") {
                            StepperIndicator()
                            StepperTitle(title: "Submit")
                        }
                    }
                }
                Dialog(open <=> open, title: "Settings", show_cancel: true, show_confirm: true) { fill body { text("Dialog content", selectable: true) } }
                Dialog(open <=> open, presentation: .Embedded)
                DialogRoot(open <=> open) {
                    DialogTrigger(label: "Edit")
                    DialogContent() {
                        DialogHeader() {
                            DialogTitle(title: "Settings")
                            DialogDescription(description: "Update workspace profile")
                        }
                        DialogFooter() { DialogClose(label: "Close") }
                    }
                }
                ConfirmDialog(open <=> open, destructive: true, confirm_hold_ms: 600)
                AlertDialog(open <=> open)
                AlertDialogRoot(open <=> open) {
                    AlertDialogTrigger(label: "Remove")
                    AlertDialogContent(size: .Sm) {
                        AlertDialogHeader() {
                            AlertDialogMedia() { icon($Icons.warning, size: 24dp, color: $AppTokens.status.danger, a11y: .decorative) }
                            AlertDialogTitle(title: "Delete project?")
                            AlertDialogDescription(description: "This cannot be undone.")
                        }
                        AlertDialogFooter() {
                            AlertDialogCancel(label: "Cancel")
                            AlertDialogAction(label: "Delete", destructive: true)
                        }
                    }
                }
                Sheet(open <=> open) { text("Sheet content", selectable: true) }
                SheetRoot(open <=> open) {
                    SheetTrigger(label: "Open sheet")
                    SheetContent() {
                        SheetHeader() {
                            SheetTitle(title: "Inspector")
                            SheetDescription(description: "Surface configuration")
                        }
                        SheetFooter() { SheetClose(label: "Done") }
                    }
                }
                Drawer(open <=> open) { text("Drawer content", selectable: true) }
                DrawerRoot(open <=> open) {
                    DrawerTrigger(label: "Open drawer")
                    DrawerContent() {
                        fill handle { DrawerHandle() }
                        DrawerHeader() {
                            DrawerTitle(title: "Activity")
                            DrawerDescription(description: "Recent render jobs")
                        }
                        DrawerFooter() { DrawerClose(label: "Close") }
                    }
                }
                Popover(open <=> open, title: "Details") { fill body { text("Popover content", selectable: true) } }
                PopoverRoot(open <=> open) {
                    PopoverAnchor() { Badge(label: "Anchored") }
                    PopoverTrigger(label: "Open popover")
                    PopoverContent() {
                        fill arrow { PopoverArrow() }
                        PopoverHeader() {
                            PopoverTitle(title: "Dimensions")
                            PopoverDescription(description: "Set layer dimensions")
                        }
                        PopoverFooter() { PopoverClose(label: "Done") }
                    }
                }
                TooltipProvider() {
                    Tooltip(message: "Keyboard help")
                    TooltipRoot(open <=> open) {
                        TooltipTrigger(label: "Copy")
                        TooltipContent() {
                            fill arrow { TooltipArrow() }
                            row(gap: 6dp, align_y: .center) {
                                text("Copy shortcut", selectable: false)
                                Kbd(chord: "Ctrl+C")
                            }
                        }
                    }
                }
                HoverCard(description: "Preview details") { text("More information", selectable: true) }
                HoverCardRoot(open <=> open) {
                    HoverCardTrigger(label: "@fret_ui")
                    HoverCardContent() {
                        fill arrow { HoverCardArrow() }
                        HoverCardHeader() {
                            HoverCardTitle(title: "@fret_ui")
                            HoverCardDescription(description: "Composable GPU UI primitives")
                        }
                    }
                }
                Menu(items: menu_items, selected: selected, open <=> maybe_open) {
                    on select(key) => set selected = key
                    on check_request(request) => set enabled = request.checked
                }
                Menubar(menus: [{ id: 1, label: "File", items: menu_items }])
                MenubarRoot() {
                    MenubarMenu() {
                        MenubarTrigger(label: "File")
                        MenubarContent() {
                            MenubarLabel(label: "Document")
                            MenubarGroup() {
                                MenubarItem(label: "New", shortcut: "Ctrl+N")
                                MenubarCheckboxItem(label: "Auto-save", checked <=> enabled)
                            }
                            MenubarSeparator()
                            MenubarRadioGroup(value: "a") {
                                MenubarRadioItem(value: "a", label: "Compact")
                            }
                            MenubarSub() {
                                MenubarSubTrigger(label: "Export")
                                MenubarSubContent() {
                                    MenubarItem(label: "PNG") { MenubarShortcut(chord: "Ctrl+E") }
                                }
                            }
                        }
                    }
                }
                TreeView(items: [{ id: 1, label: "src", depth: 0, branch: true, expanded: true }, { id: 2, label: "main.fret", depth: 1, selected: true }], selected <=> selected)
                TreeViewRoot::<RowKey>(selection <=> selected) {
                    TreeViewContent() {
                        TreeViewItem(value: 1, label: "src", depth: 0, branch: true, expanded: true)
                        TreeViewItem(value: 2, label: "main.fret", depth: 1, checked: true)
                        TreeViewPoolRow()
                    }
                }
                DropdownMenuRoot(open <=> open) {
                    DropdownMenuTrigger(label: "Open menu")
                    DropdownMenuContent() {
                        fill arrow { DropdownMenuArrow() }
                        DropdownMenuLabel(label: "Account")
                        DropdownMenuGroup() {
                            DropdownMenuItem(label: "Profile") { DropdownMenuShortcut(chord: "Ctrl+P") }
                            DropdownMenuCheckboxItem(label: "Status", checked <=> enabled)
                        }
                        DropdownMenuSeparator()
                        DropdownMenuRadioGroup(value: "top") {
                            DropdownMenuRadioItem(value: "top", label: "Top")
                        }
                        DropdownMenuSub() {
                            DropdownMenuSubTrigger(label: "Invite")
                            DropdownMenuSubContent() {
                                DropdownMenuItem(label: "Email")
                            }
                        }
                    }
                }
                Submenu(item: menu_items[0], selected: selected)
                ContextMenu(items: menu_items) { fill { text("Context target", selectable: false) } }
                ContextMenuRoot(open <=> open) {
                    ContextMenuTrigger(attached: true) { text("Right click", selectable: false) }
                    ContextMenuContent() {
                        ContextMenuLabel(label: "Actions")
                        ContextMenuGroup() {
                            ContextMenuItem(label: "Back") { ContextMenuShortcut(chord: "Ctrl+[") }
                            ContextMenuCheckboxItem(label: "Bookmarks", checked <=> enabled)
                        }
                        ContextMenuSeparator()
                        ContextMenuRadioGroup(value: "a") {
                            ContextMenuRadioItem(value: "a", label: "Option A")
                        }
                        ContextMenuSub() {
                            ContextMenuSubTrigger(label: "More")
                            ContextMenuSubContent() {
                                ContextMenuItem(label: "Tools")
                            }
                        }
                    }
                }
                CommandPalette()
                CommandPalette(query <=> text_value, open <=> open, show_trigger: false, items: [{ id: 1, label: "Open settings" }])
                CommandPalette(query <=> text_value, open <=> open, virtualized: true, adapter: command_window)
                CommandRoot(query <=> text_value) {
                    CommandInput(query <=> text_value)
                    CommandList() {
                        CommandLoading()
                        CommandError(message: "Failed")
                        CommandEmpty()
                        CommandGroup(heading: "Actions") { CommandOption(item: { id: 1, label: "Open settings" }) }
                        CommandSeparator()
                        CommandGroup(heading: "Quick") {
                            CommandItem(value: 1, label: "Open", keywords: "browse") {
                                CommandShortcut(strokes: ["Primary+K", "Primary+O"])
                            }
                        }
                        CommandSeparator()
                        CommandGroup(heading: "More") {
                            CommandItem(value: 2, label: "Help", always_visible: true) {
                                CommandShortcut(chord: "Primary+?")
                            }
                        }
                    }
                    CommandFooter()
                }
                CommandDialog(open <=> open, query <=> text_value) {
                    fill trigger { CommandTrigger(label: "Commands") }
                    CommandInput(query <=> text_value)
                    CommandList() {
                        CommandItem(value: 1, label: "Deploy")
                        CommandEmpty()
                    }
                }
                CommandPalette(query <=> command_query, matches: command_matches) {
                    fill results(matches: matches) {
                        for item in matches key item.id {
                            row(h: .fit, item_key: item.id, a11y_label: item.label) as part option {
                                on click => set selected = item.id
                                text(item.label, selectable: false) as part option_label
                            }
                        }
                    }
                }
                ToastViewport(expanded <=> enabled)
                Toast(open: open, presentation: .Floating, show_dismiss: true)
                UndoToast(remaining: 0.6)
                ScrollArea(h: 200dp) { text("Scrollable content", selectable: true) }
                VirtualGrid::<ChoiceItem>(adapter: null, label: "Available choices", h: 160dp) {
                    fill cell(row: r, col: c) { text(f"{r}/{c}", selectable: false) }
                }
                VirtualList::<ChoiceItem>(adapter: choice_window, label: "Dynamic virtual rows", h: 160dp) {
                    fill item(item: item, index: index) { text(item.label, selectable: false) }
                }
                AppSidebar(items: [{ id: 1, label: "Settings", icon: $Icons.settings }], h: 240dp) {
                    ResizablePanelGroup(panels: [{ id: "editor", label: "Editor" }, { id: "preview", label: "Preview" }]) {
                        fill panel(panel: panel) { text(panel.label, selectable: false) }
                    }
                }
                AppShell(items: [{ id: 1u64, label: "Overview", icon: $Icons.home }], h: 16rem) {
                    MasterDetail(detail_title: "Incident") {
                        fill list { text("List", selectable: false) }
                        fill detail { text("Detail", selectable: false) }
                    }
                }
                SettingsShell(title: "Settings", categories: [{ id: 1u64, label: "General", icon: $Icons.settings }], h: 16rem) {
                    text("Body", selectable: false)
                }
                TabBar(tabs: [{ id: 1u64, label: "Home", pinned: true, closable: false }, { id: 2u64, label: "main.rs", dirty: true }])
                TabPanel(tabs: [{ id: 1u64, label: "Doc" }], h: 12rem) {
                    text("Document", selectable: false)
                }
                SidebarProvider(h: 240dp) {
                    Sidebar(label: "Workspace", collapsible: .Icon) {
                        SidebarHeader() { SidebarTrigger() }
                        SidebarContent() {
                            SidebarGroup() {
                                SidebarGroupLabel(label: "Platform")
                                SidebarMenu() {
                                    SidebarMenuItem() {
                                        SidebarMenuButton(label: "Overview", icon: $Icons.home, active: true)
                                    }
                                }
                            }
                        }
                        SidebarFooter() { text("Footer", selectable: false) }
                    }
                    SidebarInset() { text("Inset", selectable: false) }
                }
                DataTable(columns: columns, rows: rows, selected: selected)
                DataTable(columns: columns, adapter: table_window) { fill cell(row: row) { text(f"{row.id}", selectable: true) } }
                TableRoot(label: "Compound table") {
                    TableHeader() {
                        TableRow() {
                            TableHead(label: "File", sortable: true, resizable: true, column_key: "file")
                            TableHead(label: "Size", numeric: true, column_key: "size")
                        }
                    }
                    TableBody() {
                        TableRow(selected: true) {
                            TableCell(label: "Preview.png")
                            TableCell(label: "42 KB", numeric: true)
                        }
                    }
                    TableViewport(viewport_height: 80) {
                        TableRow() { TableCell(label: "Virtual") }
                    }
                    TableFooter() {
                        TableRow() { TableCell(label: "Total") }
                    }
                    TableCaption(caption: "Exports")
                }
                DataGrid(selection <=> selected) { fill tile { frame(w: 92dp, h: 54dp, skin: GridTileSkin, item_key: 1) as part tile { text("Preview", selectable: false) } } }
                Pagination(page <=> page, page_count: 9)
                PaginationRoot(label: "Pages") {
                    PaginationContent() {
                        PaginationItem() { PaginationPrevious() }
                        PaginationItem() { PaginationLink(label: "1", active: true) }
                        PaginationItem() { PaginationEllipsis() }
                        PaginationItem() { PaginationNext() }
                    }
                }
                Calendar(view: calendar)
                CalendarBody(view: calendar)
                DateField(view: date)
                DateSegments(view: date)
                DatePicker(view: { open: true, draft: "2026-12-10", invalid: false, error: null, value: "2026-12-10" }, calendar_view: calendar)
                TimePicker(view: time, show_slots: true)
                TimeSegments(view: time)
                DateTimePicker(view: { value: "2026-12-10T09:30:00", draft: null, date: date, time: time, calendar: calendar, invalid: false, error: null })
                NavigationMenu(sections: [{ id: 1, label: "Docs", links: [{ id: 11, title: "Overview", description: "Architecture" }] }], active: 1)
                NavigationMenuRoot() {
                    NavigationMenuList() {
                        NavigationMenuItem(active: true) {
                            NavigationMenuTrigger(label: "Guides")
                            NavigationMenuContent() {
                                NavigationMenuLink(title: "Getting Started", description: "Quick tour")
                            }
                        }
                        NavigationMenuIndicator(active: true)
                    }
                }
                Banner(message: "Build ready", tone: .Success, action_label: "Open", dismissible: true)
                CalloutRoot(tone: .Info, border_edge: .Start) {
                    text("Root callout", selectable: false)
                }
                Callout(title: "Tip", description: "Use quick open.", shortcut_action: "Quick Open", shortcut_fallback: "Ctrl+K", dismissible: true)
                StatusIndicator(tone: .Success, variant: .Dot, label: "Online", show_label: true)
                CopyButton(value: "fret check", copied: enabled)
                CodeBlockHeader(title: "main.fret", language: "fret", value: "row()")
                CodeBlockLine(code: "row()", line_number: 1)
                CodeBlock(title: "sample.fret", language: "fret", lines: [{ id: 1, text: "@fret(1)", number: 1 }, { id: 2, text: "row()", number: 2, highlighted: true }], show_line_numbers: true)
                BadgeAnchor(count: 12) { IconButton(icon: $Icons.info, a11y_label: "Notifications") }
                Chip(label: "Filter", kind: .Filter, selected <=> enabled)
                Chip(label: "Tag", kind: .Input)
                Fab(icon: $Icons.plus, a11y_label: "Create")
                ExtendedFab(label: "Compose", icon: $Icons.edit)
                SplitButton(label: "Deploy") {
                    DropdownMenuItem(label: "Staging")
                }
                ActionSheet(open <=> open, title: "Share", actions: [{ id: 1, label: "Copy link" }])
                ActionSheetRoot(open <=> open) {
                    ActionSheetTrigger(label: "Options")
                    ActionSheetContent() {
                        ActionSheetGroup() {
                            ActionSheetHeader(title: "Actions")
                            ActionSheetItem(label: "Delete", tone: .Destructive)
                        }
                        ActionSheetCancel()
                    }
                }
                NavBar(title: "Workspace", show_back: true)
                BottomNavBar::<RowKey>(selected <=> selected) {
                    BottomNavItem(value: 1, label: "Home", icon: $Icons.home, badge_dot: true)
                }
                NavigationRail::<RowKey>(selected <=> selected, h: 240dp) {
                    NavigationRailItem(value: 1, label: "Home", icon: $Icons.home, badge_count: 3)
                }
                AdaptiveLayout(body_ratio: 0.45, h: 12rem) {
                    fill secondary_body { text("Detail pane", selectable: false) }
                    text("Primary pane", selectable: false)
                }
                AdaptiveAppShell(items: [{ id: 1, label: "Home", icon: $Icons.home }], selected <=> selected, title: "Studio", h: 320dp) {
                    fill secondary_body { text("Shell detail", selectable: false) }
                    text("Shell body", selectable: false)
                }
                Gallery(selected_render_quality <=> render_quality, h: 640dp)
            }
        }
    }
}
"#;

fn files_under(dir: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", dir.display()))
        .map(|entry| entry.expect("directory entry"))
}

fn collect_files(dir: &Path, paths: &mut Vec<String>) {
    for entry in files_under(dir) {
        let path = entry.path();
        if entry.file_type().expect("entry type").is_dir() {
            collect_files(&path, paths);
        } else {
            paths.push(
                path.strip_prefix(repo_root())
                    .expect("repository-relative path")
                    .to_str()
                    .expect("UTF-8 registry path")
                    .replace('\\', "/"),
            );
        }
    }
}

fn registry_fs() -> MemoryPackageFs {
    let mut package_fs = MemoryPackageFs::new();
    for package in [APP, ICONS] {
        let mut paths = Vec::new();
        collect_files(&repo_root().join(package), &mut paths);
        for path in paths {
            let bytes = fs::read(repo_root().join(&path))
                .unwrap_or_else(|error| panic!("failed to read {path}: {error}"));
            package_fs.insert_bytes(path, bytes);
        }
    }
    package_fs
}

fn app_modules() -> Vec<String> {
    let mut modules = Vec::new();
    collect_files(&repo_root().join(APP), &mut modules);
    modules.retain(|path| path.ends_with(".fret"));
    modules.sort();
    modules
}

#[test]
fn app_inventory_exports_and_format_are_canonical() {
    let modules = app_modules();
    assert!(!modules.is_empty());
    assert_eq!(
        modules,
        MODULES
            .iter()
            .map(|module| format!("{APP}/src/{module}"))
            .collect::<Vec<_>>()
    );

    let manifest: toml::Table = fs::read_to_string(repo_root().join(APP).join("fret.toml"))
        .expect("App manifest")
        .parse()
        .expect("valid TOML");
    let lints = manifest["lints"].as_table().expect("App craft policy");
    for rule in [
        "visual_from_shadows_interactive_pseudo",
        "unbounded_popup_width",
        "pressed_shadowed_by_selection",
        "unemitted_component_event",
        "hover_overrides_selection_state",
        "stale_change_prop_emit",
        "positional_slot_fill_cross_package",
        "pressed_shadowed_by_state",
        "border_color_without_border_width",
        "dead_press_on_primitive",
        "live_region_label_masks_body",
        "dead_hit_none_pseudo",
        "state_border_width_shift",
        "unbounded_popup_content_width",
        "string_semantic_prop",
        "desynced_bg_color_transition",
        "implicit_icon_color",
    ] {
        assert_eq!(lints[rule].as_str(), Some("deny"), "{rule}");
    }
    let exports = manifest["exports"].as_table().expect("App exports");
    let expected = [
        (".", "src/index.fret"),
        ("./core", "src/core.fret"),
        ("./themes", "src/themes.fret"),
        ("./gallery", "src/gallery.fret"),
    ];
    assert_eq!(exports.len(), expected.len());
    for (export, path) in expected {
        assert_eq!(exports[export].as_str(), Some(path), "{export}");
    }

    assert_eq!(
        manifest["dependencies"]["@fret_ui/icons"]["path"].as_str(),
        Some("../fret-ui-icons")
    );

    for path in modules {
        let source = read_source(repo_root().join(&path)).expect("UTF-8 App module");
        assert!(source.starts_with("@fret(1)\n"), "{path}");
        let formatted = format_source(&source)
            .unwrap_or_else(|error| panic!("failed to format {path}: {error}"));
        assert_eq!(formatted, source, "{path}");
    }
}

#[test]
fn app_library_compiles_cleanly() {
    let package_fs = registry_fs();
    assert!(package_fs.read_utf8(&format!("{APP}/fret.toml")).is_some());
    let library = compile_package(&package_fs, APP, None, &CompileOptions::default());
    assert!(library.diagnostics.is_empty(), "{:#?}", library.diagnostics);
    assert!(library.fretb.is_none());
}

fn compile_app(source: &str) -> CompileOutput {
    compile_app_with_manifest(APP_MANIFEST, source)
}

fn compile_app_with_manifest(manifest: &str, source: &str) -> CompileOutput {
    let mut package_fs = registry_fs();
    package_fs.insert_text("registry_app/fret.toml", manifest);
    package_fs.insert_text("registry_app/src/main.fret", source);
    let app = compile(&package_fs, "registry_app", None);
    assert!(app.diagnostics.is_empty(), "{:#?}", app.diagnostics);
    app
}

fn verify_app(app: &CompileOutput) -> Bundle<'_> {
    let snapshot = app.abi_snapshot.as_ref().expect("App ABI snapshot");
    let bundle = Bundle::verify(
        app.fretb.as_deref().expect("linked App .fretb"),
        BundleRole::App,
        Some(snapshot.host_schema_hash),
    );
    assert_eq!(bundle.header.presentation_hash, snapshot.presentation_hash);
    bundle
}

#[test]
fn app_root_import_excludes_gallery_host_bindings() {
    let app = compile_app(
        r#"@fret(1)
import { Button } from "@fret_ui/app"

extern readonly enabled: Bool = "registry.enabled"
action apply() = "registry.apply"

export component RegistryApp() {
    Button(disabled: !enabled) { on activate => emit apply() }
}
"#,
    );
    let bus = verify_app(&app).host_bus();
    assert_eq!(bus.header.extern_count, 1);
    assert_eq!(bus.header.action_count, 1);
    assert_eq!(
        bus.extern_slot(0).unwrap().key_hash(),
        blake3_64(b"registry.enabled")
    );
    assert_eq!(
        bus.action(0).unwrap().key_hash(),
        blake3_64(b"registry.apply")
    );
}

#[test]
fn app_consumer_cannot_import_an_internal_component_module() {
    let mut package_fs = registry_fs();
    package_fs.insert_text("registry_app/fret.toml", APP_MANIFEST);
    package_fs.insert_text(
        "registry_app/src/main.fret",
        r#"@fret(1)
import "@fret_ui/app/components/button.fret"
export component RegistryApp() { row() }
"#,
    );
    let app = compile_package(
        &package_fs,
        "registry_app",
        None,
        &CompileOptions::default(),
    );
    assert!(app.fretb.is_none());
    let [error] = app.diagnostics.as_slice() else {
        panic!(
            "expected one module-export error, got {:#?}",
            app.diagnostics
        );
    };
    assert_eq!(error.code, "E603");
    assert_eq!(
        error.message,
        "`@fret_ui/app/components/button.fret` is missing from the package's `[exports]`"
    );
}

#[test]
fn linked_app_compiles_all_exports_and_preserves_secret_binding() {
    let app = compile_app_with_manifest(APP_LINKED_MANIFEST, APP_SOURCE);
    let bundle = verify_app(&app);
    let bus = bundle.host_bus();
    let password = (0..bus.header.extern_count as usize)
        .filter_map(|index| bus.extern_slot(index))
        .find(|slot| slot.key_hash() == blake3_64(b"registry.password"))
        .expect("PasswordInput host binding");
    assert_eq!(password.flags() & EXTERN_FLAG_READONLY, 0);
    let text_input = (0..bus.header.control_wrap_count as usize)
        .filter_map(|index| bus.control_wrap(index))
        .find(|wrap| wrap.controller_tag_hash() == blake3_64(b"headless::TextInput"))
        .expect("secret text input controller");
    assert_eq!(text_input.flags(), 0);
    for tag in [
        "headless::DataTable",
        "headless::DataGrid",
        "headless::DatePicker",
    ] {
        let hash = blake3_64(tag.as_bytes());
        assert!(
            (0..bus.header.control_wrap_count as usize)
                .filter_map(|index| bus.control_wrap(index))
                .any(|wrap| wrap.controller_tag_hash() == hash),
            "missing Kit controller {tag}"
        );
    }

    let rom = TemplateRom::decode(&bundle);
    let root = rom
        .owners
        .values()
        .find(|owner| owner.name == "RegistryApp")
        .unwrap();
    assert_all_exports_instantiated(&rom, root);
    assert_password_editor_binding(&bundle, &rom, root, password.slot_id());
}

const SECRET_TEXT_LOCK: u16 = ROM_NODE_SECRET | ROM_NODE_CLIP_X | ROM_NODE_CLIP_Y;

struct TemplateRom<'a> {
    strings: SafeBytes<'a>,
    owners: BTreeMap<u32, Template<'a>>,
}

struct Template<'a> {
    id: u16,
    name: &'a str,
    records: Vec<SafeBytes<'a>>,
    bindings: &'a [[u8; 20]],
}

fn rom_string(pool: SafeBytes<'_>, id: u32) -> Option<&str> {
    let count = pool.u32_le(0)?;
    if id >= count {
        return None;
    }
    let entry = 32 + id as usize * 8;
    let offset = pool.u32_le(entry)? as usize;
    let len = pool.u32_le(entry + 4)? as usize;
    std::str::from_utf8(pool.slice(32 + count as usize * 8 + offset, len)?).ok()
}

impl<'a> TemplateRom<'a> {
    fn decode(bundle: &Bundle<'a>) -> Self {
        let strings = SafeBytes::new(bundle.require_section(SectionKind::StringAndSymPool));
        let raw = SafeBytes::new(bundle.require_section(SectionKind::TemplateRom));
        let mut offset = 16;
        let mut owners = BTreeMap::new();
        for _ in 0..raw.u32_le(0).unwrap() {
            let id = raw.u16_le(offset).unwrap();
            let name = rom_string(strings, raw.u32_le(offset + 4).unwrap()).unwrap();
            let bindings = raw.u32_le(offset + 8).unwrap() as usize;
            let nodes = raw.u32_le(offset + 12).unwrap() as usize;
            offset += 16;
            let records = (0..nodes)
                .map(|_| {
                    let refs = usize::from(raw.u16_le(offset + 2).unwrap());
                    let words = usize::from(raw.u16_le(offset + 18).unwrap());
                    let len = 20 + (refs + words) * 4;
                    let record = SafeBytes::new(raw.slice(offset, len).unwrap());
                    offset += len;
                    record
                })
                .collect();
            let len = bindings * 20;
            let bindings = raw.slice(offset, len).unwrap().as_chunks::<20>().0;
            offset += len;
            assert!(
                owners
                    .insert(
                        u32::from(id),
                        Template {
                            id,
                            name,
                            records,
                            bindings
                        }
                    )
                    .is_none()
            );
        }
        Self { strings, owners }
    }

    fn name(&self, record: SafeBytes<'_>) -> Option<&'a str> {
        rom_string(self.strings, record.u32_le(8).unwrap())
    }
}

impl<'a> Template<'a> {
    fn children(&self, parent: usize) -> impl Iterator<Item = usize> + '_ {
        let end = parent + self.records[parent].u32_le(4).unwrap() as usize;
        let mut next = parent + 1;
        std::iter::from_fn(move || {
            if next >= end {
                return None;
            }
            let child = next;
            next += self.records[child].u32_le(4).unwrap() as usize;
            Some(child)
        })
    }

    fn node(&self, rom: &TemplateRom<'_>, name: &str) -> usize {
        self.records
            .iter()
            .position(|&record| {
                record.u16_le(0) == Some(RomRecordTag::Node as u16)
                    && rom.name(record) == Some(name)
            })
            .unwrap_or_else(|| panic!("missing {name} in {}", self.name))
    }

    fn child(&self, parent: usize, kind: SyntaxKind) -> usize {
        self.children(parent)
            .find(|&id| self.records[id].u16_le(0) == Some(kind as u16))
            .unwrap_or_else(|| panic!("missing child {kind:?} in {}", self.name))
    }

    fn actual(&self, rom: &TemplateRom<'_>, node: usize, name: &str) -> usize {
        self.children(self.child(node, SyntaxKind::Actuals))
            .find(|&id| rom.name(self.records[id]) == Some(name))
            .unwrap_or_else(|| panic!("missing actual {name} in {}", self.name))
    }

    fn expression_binding(&self, record: usize) -> SafeBytes<'a> {
        let record = self.records[record];
        assert_eq!(record.u16_le(2), Some(1), "expected one expression");
        SafeBytes::new(&self.bindings[record.u32_le(20).unwrap() as usize])
    }

    fn value_binding(&self, rom: &TemplateRom<'_>, node: usize, source: &str) -> SafeBytes<'a> {
        let value = self.actual(rom, node, "value");
        let binding = self.child(value, SyntaxKind::Binding);
        assert_eq!(
            self.records[binding].u16_le(16).unwrap() & 0b11,
            2,
            "value must be writable"
        );
        let writable = self.child(binding, SyntaxKind::Writable);
        assert_eq!(rom.name(self.records[writable]), Some(source));
        let binding = self.expression_binding(value);
        assert_eq!(
            rom_string(rom.strings, binding.u32_le(0).unwrap()),
            Some("value")
        );
        binding
    }

    fn param(&self, rom: &TemplateRom<'_>, name: &str) -> (usize, u16) {
        let params = self.child(0, SyntaxKind::CompParams);
        let (ordinal, record) = self
            .children(params)
            .filter(|&id| {
                let record = self.records[id];
                record.u16_le(0) == Some(RomRecordTag::Param as u16)
                    && record.u16_le(16).unwrap() & 0b11 != 3
            })
            .enumerate()
            .find(|&(_, id)| rom.name(self.records[id]) == Some(name))
            .unwrap_or_else(|| panic!("missing parameter {name} in {}", self.name));
        (record, u16::try_from(ordinal).unwrap())
    }

    fn value_param_slot(&self, rom: &TemplateRom<'_>, label_slot: u16) -> u16 {
        let (record, value) = self.param(rom, "value");
        let (_, label) = self.param(rom, "label");
        assert_eq!(
            self.records[record].u16_le(16).unwrap() & 0b11,
            2,
            "required inout value"
        );
        // Component parameters occupy consecutive slots in declaration order.
        label_slot.checked_sub(label).unwrap() + value
    }
}

fn call_target(record: SafeBytes<'_>) -> Option<u32> {
    if record.u16_le(0) == Some(RomRecordTag::Node as u16)
        && record.u16_le(16).unwrap() & ROM_NODE_COMPONENT != 0
    {
        assert_eq!(record.u16_le(18), Some(1));
        return record.u32_le(20 + usize::from(record.u16_le(2).unwrap()) * 4);
    }
    None
}

fn assert_all_exports_instantiated(rom: &TemplateRom<'_>, root: &Template<'_>) {
    let mut exports = BTreeMap::new();
    for path in app_modules() {
        let source = fs::read_to_string(repo_root().join(&path)).unwrap();
        let parse = fret_syntax::parse(&source);
        assert!(parse.is_ok(), "{path}: {:?}", parse.diagnostics());
        let module = Module::cast(parse.root()).unwrap();
        for component in module.components().filter(|component| {
            component
                .visibility()
                .is_some_and(|visibility| !visibility.is_package())
        }) {
            let name = component
                .name()
                .unwrap()
                .segments()
                .next()
                .unwrap()
                .text()
                .to_owned();
            assert!(
                exports.insert(name, path.clone()).is_none(),
                "duplicate public component in {path}"
            );
        }
    }

    let mut visited = BTreeSet::new();
    let mut instantiated = BTreeSet::new();
    let mut pending = root
        .records
        .iter()
        .copied()
        .filter_map(call_target)
        .collect::<Vec<_>>();
    while let Some(target) = pending.pop() {
        if visited.insert(target) {
            let template = &rom.owners[&target];
            instantiated.insert(template.name);
            pending.extend(template.records.iter().copied().filter_map(call_target));
        }
    }
    exports.retain(|name, _| !instantiated.contains(name.as_str()));
    assert!(
        exports.is_empty(),
        "exports missing from linked fixture: {exports:?}"
    );
}

fn assert_password_editor_binding(
    bundle: &Bundle<'_>,
    rom: &TemplateRom<'_>,
    root: &Template<'_>,
    password_slot: u32,
) {
    let password = root.node(rom, "PasswordInput");
    let input = &rom.owners[&call_target(root.records[password]).unwrap()];
    assert_eq!(input.name, "PasswordInput");
    let editor = input.node(rom, "PasswordEditor");
    let wrapper = &rom.owners[&call_target(input.records[editor]).unwrap()];
    assert_eq!(wrapper.name, "PasswordEditor");
    assert!(wrapper.records.iter().any(|&record| {
        record.u16_le(0) == Some(RomRecordTag::WrapsClause as u16)
            && rom.name(record) == Some("headless::TextInput")
    }));
    let text = wrapper.node(rom, "text_input");
    assert_eq!(
        wrapper.records[text].u16_le(16).unwrap() & SECRET_TEXT_LOCK,
        SECRET_TEXT_LOCK
    );

    let host = root.value_binding(rom, password, "password");
    let component = input.value_binding(rom, editor, "value");
    let text_value = wrapper.value_binding(rom, text, "value");

    let dag = SafeBytes::new(bundle.require_section(SectionKind::FlatExprDag));
    let (count, ops) = verify_flat_expr_dag_directory(dag.as_bytes(), bundle.header.role).unwrap();
    let load_slot = |owner: &Template<'_>, binding: SafeBytes<'_>, opcode| {
        let index = binding.u32_le(4).unwrap() as usize;
        assert!(index < count);
        let desc = SafeBytes::new(dag.slice(16 + index * 16, 16).unwrap());
        assert_eq!(
            desc.u16_le(4),
            Some(1),
            "value DAG must load directly from its source"
        );
        assert_eq!(desc.u16_le(6), binding.u16_le(10));
        assert_eq!(desc.u8_at(8), Some(0));
        assert_eq!(binding.u8_at(12), Some(0));
        assert_eq!(desc.u16_le(10), Some(owner.id));
        let op = SafeBytes::new(
            dag.slice(ops + desc.u32_le(0).unwrap() as usize * 8, 8)
                .unwrap(),
        );
        assert_eq!(op.u8_at(0), Some(opcode));
        op.u16_le(2).unwrap()
    };
    for binding in [host, component, text_value] {
        assert_eq!(binding.u16_le(10), Some(TY_STRING_ID));
        assert_eq!(binding.u8_at(12), Some(0));
    }
    assert_eq!(
        u32::from(load_slot(root, host, OP_LOAD_EXTERN)),
        password_slot
    );

    let (label, _) = input.param(rom, "label");
    let label_default = input.expression_binding(label);
    assert_eq!(
        rom_string(rom.strings, label_default.u32_le(0).unwrap()),
        Some("label")
    );
    let label_slot = label_default.u16_le(8).unwrap();
    assert_eq!(
        load_slot(input, component, OP_LOAD_PARAM),
        input.value_param_slot(rom, label_slot)
    );

    let editor_label = wrapper.expression_binding(wrapper.actual(rom, text, "a11y_label"));
    let label_slot = load_slot(wrapper, editor_label, OP_LOAD_PARAM);
    assert_eq!(
        load_slot(wrapper, text_value, OP_LOAD_PARAM),
        wrapper.value_param_slot(rom, label_slot)
    );
}

#[test]
fn official_button_slots_reject_nested_buttons_in_both_press_modes() {
    let mut fs = registry_fs();
    fs.insert_text("registry_app/fret.toml", APP_MANIFEST);
    fs.insert_text(
        "registry_app/src/main.fret",
        r#"@fret(1)
import { Button, CheckboxGroup, DataTable, Dialog, Menu, Rating, Toolbar } from "@fret_ui/app"

component Wrapped() {
    Button(label: "Wrapper") {
        fill prefix => slot entry
    }
}
export component RegistryApp(hold_ms: Int?) {
    col {
        Button(label: "Outer", hold_ms: hold_ms) {
            fill prefix { Button(label: "Inner prefix") }
            fill suffix { Button(label: "Inner suffix") }
        }
        Wrapped() { fill entry { Button(label: "Relayed inner") } }
        button as part raw_rating { rating { row @wire(headless::Rating::Item) as part item } }
        button as part raw_component_rating { Rating() }
        Wrapped() { fill entry { Rating() } }
        button as part raw_checkbox_group { CheckboxGroup(items: [{ id: 1u64, label: "Choice" }]) }
        DataTable()
        Dialog()
        Menu()
        Toolbar()
    }
}
"#,
    );
    let result = compile_package(&fs, "registry_app", None, &CompileOptions::default());
    assert!(result.fretb.is_some(), "{:#?}", result.diagnostics);
    assert_eq!(result.diagnostics.len(), 7, "{:#?}", result.diagnostics);
    assert!(
        result
            .diagnostics
            .iter()
            .all(|d| d.code == "nested_interactive_control"),
        "{:#?}",
        result.diagnostics
    );
}
