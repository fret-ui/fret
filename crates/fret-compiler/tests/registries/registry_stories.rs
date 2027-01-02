use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::Path,
};

use fret_compiler::{
    CompileOptions, MANIFEST_FILENAME, MemoryPackageFs, PackageRole, blake3_128_domain,
    format_source, parse_manifest,
};
use fret_loader::{
    BundleRole, SectionKind, verify_flat_expr_dag_directory, verify_fretb_envelope,
    verify_host_bus_bindings,
};
use fret_syntax::{
    ast::{AstNode, Module},
    decode_string_literal,
};

use crate::registry_support::{compile_clean, read_source, repo_root};

const REGISTRY: &str = "registries/stories";
const STORY_HEADER: &str = "// fret-story ";
const DEPENDENCIES: [(&str, &str); 5] = [
    ("@fret_ui/app", "fret-ui-app"),
    ("@fret_ui/game", "fret-ui-game"),
    ("@fret_ui/hud_recipes", "recipes/hud"),
    ("@fret_ui/icons", "fret-ui-icons"),
    ("@fret_ui/studio", "fret-ui-studio"),
];
const CONSUMER_HELPERS: [(&str, &str); 3] = [
    (
        "app/_collections_page.fret",
        "app/support/collections_page/index.fret",
    ),
    (
        "app/_command_palette.fret",
        "app/support/command_palette/index.fret",
    ),
    ("app/_craft_page.fret", "app/support/craft_page/index.fret"),
];
const INTERNAL_MODULES: [&str; 3] = [
    "app/support/gallery_palette/index.fret",
    "app/support/page_styles/index.fret",
    "app/support/themes/index.fret",
];

struct Story {
    path: &'static str,
    id: &'static str,
    alias: &'static str,
    title: &'static str,
    symbols: &'static [&'static str],
    viewport: [u32; 2],
    fixture: Option<&'static str>,
}

// Workbench stories are exposed through the package root only, alongside
// the reusable components. Each other story also has an explicit subpath.
const WORKBENCHES: [(&str, &str); 3] = [
    ("app/export_preview.fret", "ExportPreviewWorkbench"),
    ("app/list_detail.fret", "ListDetailWorkbench"),
    ("app/preferences_workbench.fret", "PreferencesWorkbench"),
];

const STORIES: [Story; 53] = [
    Story {
        path: "app/adaptive_shell.fret",
        id: "app.adaptive-shell",
        alias: "AppAdaptiveShell",
        title: "Adaptive application shell",
        symbols: &[
            "AppBreakpoints",
            "AppShell",
            "MasterDetail",
            "SettingsShell",
        ],
        viewport: [1280, 760],
        fixture: None,
    },
    Story {
        path: "app/app_shell.fret",
        id: "app.app-shell",
        alias: "AppShell",
        title: "Project shell",
        symbols: &[
            "AppSidebar",
            "ResizablePanelGroup",
            "ResizablePanel",
            "ResizableHandle",
            "Kbd",
        ],
        viewport: [900, 440],
        fixture: None,
    },
    Story {
        path: "app/collections.fret",
        id: "app.collections",
        alias: "AppCollections",
        title: "Exports and preview assets",
        symbols: &[
            "Toolbar",
            "Button",
            "Card",
            "CardFrame",
            "DataTable",
            "Pagination",
            "DataGrid",
            "EmptyState",
        ],
        viewport: [1220, 860],
        fixture: Some("app.collections"),
    },
    Story {
        path: "app/compound_carousel.fret",
        id: "app.compound-carousel",
        alias: "AppCompoundCarousel",
        title: "Compound Embla carousel primitives",
        symbols: &[
            "CarouselRoot",
            "CarouselContent",
            "CarouselItem",
            "CarouselPrevious",
            "CarouselNext",
            "CarouselDots",
            "CarouselDot",
            "CarouselStatus",
            "CarouselAutoplayToggle",
            "CarouselThumb",
        ],
        viewport: [960, 760],
        fixture: None,
    },
    Story {
        path: "app/compound_choices.fret",
        id: "app.compound-choices",
        alias: "AppCompoundChoices",
        title: "Compound select and inline combobox",
        symbols: &[
            "SelectRoot",
            "SelectTrigger",
            "SelectValue",
            "SelectContent",
            "SelectGroup",
            "SelectLabel",
            "SelectSeparator",
            "SelectItem",
            "SelectEmpty",
            "ComboboxRoot",
            "ComboboxInput",
            "ComboboxTrigger",
            "ComboboxValue",
            "ComboboxClear",
            "ComboboxContent",
            "ComboboxList",
            "ComboboxGroup",
            "ComboboxLabel",
            "ComboboxSeparator",
            "ComboboxItem",
            "ComboboxEmpty",
            "ComboboxCreateItem",
        ],
        viewport: [920, 460],
        fixture: None,
    },
    Story {
        path: "app/compound_menus.fret",
        id: "app.compound-menus",
        alias: "AppCompoundMenus",
        title: "Compound dropdown and context menus",
        symbols: &[
            "DropdownMenuRoot",
            "DropdownMenuTrigger",
            "DropdownMenuContent",
            "DropdownMenuGroup",
            "DropdownMenuLabel",
            "DropdownMenuItem",
            "DropdownMenuCheckboxItem",
            "DropdownMenuRadioGroup",
            "DropdownMenuRadioItem",
            "DropdownMenuSeparator",
            "DropdownMenuShortcut",
            "DropdownMenuSub",
            "DropdownMenuSubTrigger",
            "DropdownMenuSubContent",
            "DropdownMenuArrow",
            "ContextMenuRoot",
            "ContextMenuTrigger",
            "ContextMenuContent",
            "ContextMenuGroup",
            "ContextMenuLabel",
            "ContextMenuItem",
            "ContextMenuCheckboxItem",
            "ContextMenuRadioGroup",
            "ContextMenuRadioItem",
            "ContextMenuSeparator",
            "ContextMenuShortcut",
            "ContextMenuSub",
            "ContextMenuSubTrigger",
            "ContextMenuSubContent",
        ],
        viewport: [920, 520],
        fixture: None,
    },
    Story {
        path: "app/compound_overlays.fret",
        id: "app.compound-overlays",
        alias: "AppCompoundOverlays",
        title: "Compound modal and edge overlays",
        symbols: &[
            "DialogRoot",
            "DialogTrigger",
            "DialogContent",
            "DialogHeader",
            "DialogTitle",
            "DialogDescription",
            "DialogFooter",
            "DialogClose",
            "AlertDialogRoot",
            "AlertDialogTrigger",
            "AlertDialogContent",
            "AlertDialogHeader",
            "AlertDialogMedia",
            "AlertDialogTitle",
            "AlertDialogDescription",
            "AlertDialogFooter",
            "AlertDialogCancel",
            "AlertDialogAction",
            "SheetRoot",
            "SheetTrigger",
            "SheetContent",
            "SheetHeader",
            "SheetTitle",
            "SheetDescription",
            "SheetFooter",
            "SheetClose",
            "DrawerRoot",
            "DrawerTrigger",
            "DrawerContent",
            "DrawerHandle",
            "DrawerHeader",
            "DrawerTitle",
            "DrawerDescription",
            "DrawerFooter",
            "DrawerClose",
        ],
        viewport: [920, 480],
        fixture: None,
    },
    Story {
        path: "app/compound_popovers.fret",
        id: "app.compound-popovers",
        alias: "AppCompoundPopovers",
        title: "Compound popovers, tooltips, and hover cards",
        symbols: &[
            "PopoverRoot",
            "PopoverTrigger",
            "PopoverAnchor",
            "PopoverContent",
            "PopoverHeader",
            "PopoverTitle",
            "PopoverDescription",
            "PopoverFooter",
            "PopoverClose",
            "PopoverArrow",
            "TooltipRoot",
            "TooltipTrigger",
            "TooltipContent",
            "TooltipArrow",
            "HoverCardRoot",
            "HoverCardTrigger",
            "HoverCardContent",
            "HoverCardHeader",
            "HoverCardTitle",
            "HoverCardDescription",
            "HoverCardArrow",
        ],
        viewport: [920, 480],
        fixture: None,
    },
    Story {
        path: "app/compound_sortable.fret",
        id: "app.compound-sortable",
        alias: "AppCompoundSortable",
        title: "Compound sortable lists and cross-container Kanban DnD",
        symbols: &[
            "SortableRoot",
            "SortableList",
            "SortableItem",
            "SortableHandle",
            "SortableOverlay",
            "SortableDropIndicator",
        ],
        viewport: [1040, 720],
        fixture: None,
    },
    Story {
        path: "app/compound_disclosure_and_selection.fret",
        id: "app.compound-disclosure-and-selection",
        alias: "AppCompoundDisclosureAndSelection",
        title: "Compound tabs, accordion, collapsible, toggle group, and radio group",
        symbols: &[
            "TabsRoot",
            "TabsList",
            "TabsTrigger",
            "TabsContent",
            "TabsIndicator",
            "TabsClose",
            "TabsScrollArea",
            "AccordionRoot",
            "AccordionSection",
            "AccordionTrigger",
            "AccordionContent",
            "CollapsibleRoot",
            "CollapsibleTrigger",
            "CollapsibleContent",
            "ToggleGroupRoot",
            "ToggleGroupItem",
            "ToggleGroupSeparator",
            "RadioGroupRoot",
            "RadioGroupItem",
            "RadioGroupIndicator",
            "RadioGroupLabel",
        ],
        viewport: [980, 680],
        fixture: None,
    },
    Story {
        path: "app/compound_command_and_table.fret",
        id: "app.compound-command-and-table",
        alias: "AppCompoundCommandAndTable",
        title: "Compound Card, Command, and Table primitives",
        symbols: &[
            "CardRoot",
            "CardHeader",
            "CardTitle",
            "CardDescription",
            "CardAction",
            "CardContent",
            "CardFooter",
            "CommandRoot",
            "CommandDialog",
            "CommandTrigger",
            "CommandInput",
            "CommandList",
            "CommandEmpty",
            "CommandGroup",
            "CommandItem",
            "CommandSeparator",
            "CommandShortcut",
            "CommandLoading",
            "CommandError",
            "CommandFooter",
            "TableRoot",
            "TableHeader",
            "TableBody",
            "TableViewport",
            "TableFooter",
            "TableRow",
            "TableHead",
            "TableCell",
            "TableCaption",
        ],
        viewport: [1120, 820],
        fixture: None,
    },
    Story {
        path: "app/compound_release_console.fret",
        id: "app.compound-release-console",
        alias: "AppCompoundReleaseConsole",
        title: "Compound release console",
        symbols: &[
            "SidebarProvider",
            "Sidebar",
            "SidebarHeader",
            "SidebarContent",
            "SidebarFooter",
            "SidebarGroup",
            "SidebarGroupLabel",
            "SidebarMenu",
            "SidebarMenuItem",
            "SidebarMenuButton",
            "SidebarTrigger",
            "SidebarInset",
            "FieldRoot",
            "FieldLabel",
            "FieldDescription",
            "FieldError",
            "FieldContent",
            "FieldSeparator",
            "InputGroup",
            "InputGroupAddon",
            "InputGroupButton",
            "InputGroupText",
            "InputGroupInput",
            "InputGroupTextarea",
            "BreadcrumbRoot",
            "BreadcrumbList",
            "BreadcrumbItem",
            "BreadcrumbLink",
            "BreadcrumbPage",
            "BreadcrumbSeparator",
            "BreadcrumbEllipsis",
            "PaginationRoot",
            "PaginationContent",
            "PaginationItem",
            "PaginationLink",
            "PaginationPrevious",
            "PaginationNext",
            "PaginationEllipsis",
            "CheckboxGroupRoot",
            "CheckboxGroupSelectAll",
            "CheckboxGroupItem",
            "SegmentedControlRoot",
            "SegmentedControlItem",
            "AlertRoot",
            "AlertTitle",
            "AlertDescription",
            "AlertAction",
            "EmptyRoot",
            "EmptyHeader",
            "EmptyMedia",
            "EmptyTitle",
            "EmptyDescription",
            "EmptyContent",
            "StepperRoot",
            "StepperItem",
            "StepperTrigger",
            "StepperIndicator",
            "StepperTitle",
            "StepperDescription",
            "StepperSeparator",
            "AvatarRoot",
            "AvatarImage",
            "AvatarFallback",
            "AvatarBadge",
            "AvatarGroup",
            "AvatarGroupCount",
        ],
        viewport: [1120, 820],
        fixture: None,
    },
    Story {
        path: "app/controls.fret",
        id: "app.controls",
        alias: "AppControls",
        title: "App input and choice controls",
        symbols: &[
            "Input",
            "InputGroup",
            "Autocomplete",
            "CheckboxGroup",
            "RangeSlider",
            "Rating",
            "Stepper",
            "Toggle",
            "ToggleGroup",
            "ButtonGroup",
            "Button",
            "IconButton",
        ],
        viewport: [720, 760],
        fixture: None,
    },
    Story {
        path: "app/craft.fret",
        id: "app.craft",
        alias: "AppCraft",
        title: "Control craft and overlays",
        symbols: &[
            "Card",
            "CardFrame",
            "Button",
            "HoldButton",
            "Tabs",
            "Accordion",
            "Collapsible",
            "ProgressBar",
            "Meter",
            "Switch",
            "Spinner",
            "Popover",
            "TooltipProvider",
            "Tooltip",
            "Menu",
            "Sheet",
            "Drawer",
            "HoverCard",
            "Alert",
            "Badge",
        ],
        viewport: [1220, 860],
        fixture: Some("app.craft"),
    },
    Story {
        path: "app/datetime.fret",
        id: "app.datetime",
        alias: "AppDateTime",
        title: "Schedule a visit",
        symbols: &[
            "Calendar",
            "CalendarBody",
            "DateField",
            "DateSegments",
            "DatePicker",
            "DateTimePicker",
            "TimePicker",
            "TimeSegments",
        ],
        viewport: [768, 640],
        fixture: None,
    },
    Story {
        path: "app/export_preview.fret",
        id: "app.export-preview",
        alias: "AppExportPreview",
        title: "Export Preview",
        symbols: &[
            "PageHeader",
            "FieldGroup",
            "SettingsRow",
            "ActionBar",
            "SegmentedControl",
            "Slider",
            "Switch",
            "ProgressBar",
        ],
        viewport: [720, 760],
        fixture: None,
    },
    Story {
        path: "app/list_detail.fret",
        id: "app.list-detail",
        alias: "AppListDetail",
        title: "Asset Library",
        symbols: &[
            "PageHeader",
            "Input",
            "ListRow",
            "FieldGroup",
            "SettingsRow",
            "ActionBar",
        ],
        viewport: [960, 640],
        fixture: None,
    },
    Story {
        path: "app/menubar_and_tree.fret",
        id: "app.menubar-and-tree",
        alias: "AppMenubarAndTree",
        title: "Menubar, tree view, spinner, and compound meter",
        symbols: &[
            "MenubarRoot",
            "MenubarMenu",
            "MenubarTrigger",
            "MenubarContent",
            "MenubarGroup",
            "MenubarLabel",
            "MenubarItem",
            "MenubarCheckboxItem",
            "MenubarRadioGroup",
            "MenubarRadioItem",
            "MenubarSeparator",
            "MenubarShortcut",
            "MenubarSub",
            "MenubarSubTrigger",
            "MenubarSubContent",
            "Menubar",
            "TreeViewRoot",
            "TreeViewContent",
            "TreeViewItem",
            "TreeViewIndent",
            "TreeViewDisclosure",
            "TreeViewCheckbox",
            "TreeViewRenameInput",
            "TreeView",
            "Spinner",
            "MeterRoot",
            "MeterLabel",
            "MeterValue",
            "MeterTrack",
            "MeterIndicator",
            "Meter",
        ],
        viewport: [1080, 720],
        fixture: None,
    },
    Story {
        path: "app/mobile_m3_shell.fret",
        id: "app.mobile-m3-shell",
        alias: "AppMobileM3Shell",
        title: "Adaptive Material 3 shell with collapsible rail, master-detail secondary body, FAB, and action sheet",
        symbols: &[
            "AdaptiveLayout",
            "AppShell",
            "NavBar",
            "BottomNavBar",
            "BottomNavItem",
            "NavigationRail",
            "NavigationRailItem",
            "Fab",
            "ExtendedFab",
            "ActionSheet",
            "ActionSheetRoot",
            "ActionSheetContent",
            "ActionSheetGroup",
            "ActionSheetHeader",
            "ActionSheetItem",
            "ActionSheetCancel",
            "Dialog",
            "CommandDialog",
            "Chip",
            "BadgeAnchor",
            "Card",
        ],
        viewport: [390, 844],
        fixture: None,
    },
    Story {
        path: "app/mobile_responsive.fret",
        id: "app.mobile-responsive",
        alias: "AppMobileResponsive",
        title: "Mobile responsive layout and touch targets",
        symbols: &[
            "window_size_class",
            "is_compact_viewport",
            "bottom_clearance",
            "PageHeader",
            "Menubar",
            "TreeView",
            "Select",
            "ListRow",
            "SettingsRow",
            "Tag",
            "Spinner",
            "Meter",
            "ActionBar",
        ],
        viewport: [390, 844],
        fixture: None,
    },
    Story {
        path: "app/navigation_and_dev.fret",
        id: "app.navigation-and-dev",
        alias: "AppNavigationAndDev",
        title: "Navigation menu, callouts, status indicators, code blocks, and action primitives",
        symbols: &[
            "NavigationMenuRoot",
            "NavigationMenuList",
            "NavigationMenuItem",
            "NavigationMenuTrigger",
            "NavigationMenuContent",
            "NavigationMenuLink",
            "NavigationMenuIndicator",
            "NavigationMenu",
            "Banner",
            "CalloutRoot",
            "Callout",
            "EmptyState",
            "StatusIndicator",
            "CopyButton",
            "CodeBlockHeader",
            "CodeBlockLine",
            "CodeBlock",
            "SplitButton",
            "Chip",
            "BadgeAnchor",
            "Card",
            "CardRoot",
        ],
        viewport: [1280, 900],
        fixture: None,
    },
    Story {
        path: "app/overlays.fret",
        id: "app.overlays",
        alias: "AppOverlays",
        title: "App overlays",
        symbols: &[
            "AlertDialog",
            "CommandGroup",
            "CommandOption",
            "CommandPalette",
            "CommandSeparator",
            "ContextMenu",
            "Button",
            "Submenu",
            "ToastViewport",
            "Toast",
            "UndoToast",
        ],
        viewport: [720, 760],
        fixture: None,
    },
    Story {
        path: "app/pin_input.fret",
        id: "app.pin-input",
        alias: "AppPinInput",
        title: "Verification code",
        symbols: &["PinInput", "SecretPinInput"],
        viewport: [560, 656],
        fixture: None,
    },
    Story {
        path: "app/preferences_workbench.fret",
        id: "app.preferences-workbench",
        alias: "AppPreferencesWorkbench",
        title: "Preferences",
        symbols: &[
            "PageHeader",
            "FieldGroup",
            "SettingsRow",
            "ActionBar",
            "SegmentedControl",
            "Switch",
        ],
        viewport: [720, 740],
        fixture: None,
    },
    Story {
        path: "app/surfaces.fret",
        id: "app.surfaces",
        alias: "AppSurfaces",
        title: "App surfaces and feedback",
        symbols: &[
            "Breadcrumb",
            "Avatar",
            "Tag",
            "TagDismiss",
            "StatusIcon",
            "Kbd",
            "KbdGroup",
            "KbdSequence",
            "ButtonGroup",
            "ButtonGroupText",
            "ButtonGroupSeparator",
            "Carousel",
            "FileDropzone",
            "Progress",
            "ProgressRoot",
            "ProgressLabel",
            "ProgressValue",
            "ProgressTrack",
            "ProgressIndicator",
            "SparkBar",
            "CapacityMeter",
            "MetricTile",
            "ComparisonRow",
            "Skeleton",
            "ScrollArea",
            "Empty",
        ],
        viewport: [720, 760],
        fixture: None,
    },
    Story {
        path: "app/tag_input.fret",
        id: "app.tag-input",
        alias: "AppTagInput",
        title: "Project tags",
        symbols: &["TagInput"],
        viewport: [560, 420],
        fixture: None,
    },
    Story {
        path: "app/virtual_collections.fret",
        id: "app.virtual_collections",
        alias: "AppVirtualCollections",
        title: "Windowed option lists",
        symbols: &[
            "Combobox",
            "Autocomplete",
            "Select",
            "CommandPalette",
            "VirtualList",
            "VirtualGrid",
        ],
        viewport: [480, 420],
        fixture: None,
    },
    Story {
        path: "app/workspace.fret",
        id: "app.workspace",
        alias: "AppWorkspace",
        title: "Project workspace",
        symbols: &[
            "Frame",
            "FramePanel",
            "Form",
            "Field",
            "NumberField",
            "Select",
            "Slider",
            "Fieldset",
            "Checkbox",
            "Switch",
            "Button",
            "Card",
            "TextArea",
            "Separator",
            "PasswordInput",
            "ConfirmDialog",
            "CardFrame",
            "SearchInput",
            "EmptyState",
            "Dialog",
            "SegmentedControl",
            "RadioGroup",
            "Combobox",
            "Badge",
        ],
        viewport: [1220, 990],
        fixture: Some("app.workspace"),
    },
    Story {
        path: "app/workspace_tabs.fret",
        id: "app.workspace-tabs",
        alias: "AppWorkspaceTabs",
        title: "Workspace document tabs",
        symbols: &["TabBar", "TabPanel", "WorkspaceTab", "TabBarVariant"],
        viewport: [1120, 760],
        fixture: None,
    },
    Story {
        path: "coexistence.fret",
        id: "coexistence",
        alias: "Coexistence",
        title: "App settings in a Studio workspace",
        symbols: &["app::Input", "app::NumberField", "studio::StatusBar"],
        viewport: [520, 240],
        fixture: None,
    },
    Story {
        path: "game/combat_and_rpg.fret",
        id: "game.combat-and-rpg",
        alias: "GameCombatAndRpg",
        title: "Combat and RPG overlays",
        symbols: &[
            "CastBar",
            "AuraStrip",
            "PromptLegend",
            "StatDiffCard",
            "TurnTimeline",
            "PartyFrame",
            "SubtitleOverlay",
            "PerfOverlay",
            "ToastQueue",
            "InventoryTransfer",
            "InventorySlotCard",
            "hud::Hotbar",
        ],
        viewport: [912, 860],
        fixture: None,
    },
    Story {
        path: "game/compound_combat_hud.fret",
        id: "game.compound-combat-hud",
        alias: "GameCompoundCombatHud",
        title: "Emberwatch · raid HUD",
        symbols: &[
            "AuraStripRoot",
            "AuraStripBadge",
            "AuraStripIcon",
            "AuraStripStacks",
            "AuraStripTimer",
            "AuraStripOverflow",
            "CastBarRoot",
            "CastBarIcon",
            "CastBarLabel",
            "CastBarTrack",
            "CastBarFill",
            "CastBarTick",
            "CombatVitalsRoot",
            "CombatVitalsResource",
            "CombatVitalsReadout",
            "CombatVitalsFill",
            "CombatVitalsTrail",
            "CombatVitalsTrack",
            "InventoryGridRoot",
            "InventoryGridCells",
            "InventoryGridDetails",
            "InventoryGridTransfer",
            "PartyFrameRoot",
            "PartyFrameMember",
            "PartyFrameName",
            "PartyFrameBadges",
            "PartyFrameVitals",
            "ItemSlotRoot",
            "ItemSlotFace",
            "ItemSlotArt",
            "ItemSlotRarity",
            "ItemSlotQuantity",
            "ItemSlotCooldown",
            "ItemSlotOverlay",
            "ItemSlotTransferTarget",
        ],
        viewport: [1920, 1080],
        fixture: None,
    },
    Story {
        path: "game/compound_tactical_overlays.fret",
        id: "game.compound-tactical-overlays",
        alias: "GameCompoundTacticalOverlays",
        title: "Relay siege · split-screen tactics",
        symbols: &[
            "PauseMenuShellRoot",
            "PauseMenuShellScrim",
            "PauseMenuShellPanel",
            "PauseMenuShellTitle",
            "PauseMenuShellStatus",
            "PauseMenuShellActions",
            "PauseMenuShellHints",
            "ObjectiveBannerRoot",
            "ObjectiveBannerHeading",
            "ObjectiveBannerBody",
            "ObjectiveBannerProgress",
            "ScoreboardRoot",
            "ScoreboardHeading",
            "ScoreboardTeamSection",
            "ScoreboardRow",
            "ScoreboardCell",
            "DeathRecapRoot",
            "DeathRecapBreakdown",
            "DeathRecapRow",
            "DeathRecapRespawn",
            "StatDiffCardRoot",
            "StatDiffCardHeading",
            "StatDiffCardRow",
            "StatDiffCardValue",
            "StatDiffCardDelta",
            "TurnTimelineRoot",
            "TurnTimelineUnit",
            "TurnTimelinePortrait",
            "TurnTimelineIndicator",
            "PromptLegendRoot",
            "PromptLegendBinding",
            "PromptLegendKeycap",
            "PromptLegendLabel",
            "WorldMarkerPinRoot",
            "WorldMarkerPinGlyph",
            "WorldMarkerPinLabel",
            "WorldMarkerPinDistance",
        ],
        viewport: [1920, 1080],
        fixture: None,
    },
    Story {
        path: "game/encounter_hud.fret",
        id: "game.encounter-hud",
        alias: "GameEncounterHud",
        title: "Encounter HUD",
        symbols: &[
            "BossHealthBar",
            "SkillBar",
            "QuestTracker",
            "CompassBar",
            "ObjectiveBanner",
            "VitalBar",
            "PromptLegend",
        ],
        viewport: [1280, 760],
        fixture: None,
    },
    Story {
        path: "game/hud_kit_suite.fret",
        id: "game.hud-kit-suite",
        alias: "GameHudKitSuite",
        title: "Controller-backed HUD",
        symbols: &[
            "hud::ResourceBar",
            "hud::CompassBar",
            "hud::ThreatRing",
            "hud::DamageNumberPool",
            "hud::CombatFeed",
            "hud::WorldMarkerPool",
            "hud::MinimapFrame",
            "hud::NameplatePool",
            "hud::CrossHotbar",
            "hud::ChatOverlay",
            "hud::SeatModalHost",
            "hud::TouchControls",
        ],
        viewport: [1024, 816],
        fixture: None,
    },
    Story {
        path: "game/overlays_and_dialogue.fret",
        id: "game.overlays-and-dialogue",
        alias: "GameOverlaysAndDialogue",
        title: "Overlays & Dialogue",
        symbols: &[
            "RadialWheel",
            "DialogueBox",
            "KillFeed",
            "LootBanner",
            "ItemCompareOverlay",
        ],
        viewport: [1280, 860],
        fixture: None,
    },
    Story {
        path: "game/pause_menu.fret",
        id: "game.pause-menu",
        alias: "GamePauseMenu",
        title: "Pause inside a play-in-editor pane",
        symbols: &["PauseMenuShell", "HudButton"],
        viewport: [960, 360],
        fixture: None,
    },
    Story {
        path: "game/rpg_systems.fret",
        id: "game.rpg-systems",
        alias: "GameRpgSystems",
        title: "RPG systems, vertical CJK, and RTL HUD",
        symbols: &[
            "GlossaryTooltip",
            "GlossaryCard",
            "VerticalNameplate",
            "DialogueBox",
            "InventoryGridTransfer",
            "ItemSlotTransferTarget",
            "CombatVitalsRoot",
            "CombatVitalsResource",
            "CombatVitalsReadout",
            "CombatVitalsTrack",
            "CombatVitalsFill",
            "CombatVitalsTrail",
        ],
        viewport: [1280, 860],
        fixture: None,
    },
    Story {
        path: "game/tactical_hud.fret",
        id: "game.tactical-hud",
        alias: "GameTacticalHud",
        title: "Tactical HUD",
        symbols: &[
            "Scoreboard",
            "DeathRecap",
            "ObjectiveBanner",
            "HudLabel",
            "HudProgress",
            "HudFill",
            "HudSafeFrame",
            "VitalBar",
            "ActionPromptChip",
            "InventoryGrid",
            "InventorySlotCard",
            "WorldMarkerPin",
        ],
        viewport: [960, 760],
        fixture: None,
    },
    Story {
        path: "game/transition_curtain.fret",
        id: "game.transition-curtain",
        alias: "GameTransitionCurtain",
        title: "Loading the next scene",
        symbols: &["TransitionCurtain"],
        viewport: [640, 360],
        fixture: None,
    },
    Story {
        path: "hud/mission.fret",
        id: "hud.mission",
        alias: "HudMission",
        title: "Mission HUD",
        symbols: &[
            "Hotbar",
            "DialogBox",
            "QuestTracker",
            "RadialWheel",
            "HoldAction",
            "InventoryTransfer",
            "KeybindCapture",
            "TypewriterDialog",
        ],
        viewport: [720, 920],
        fixture: None,
    },
    Story {
        path: "studio/canvas_workspace.fret",
        id: "studio.canvas_workspace",
        alias: "StudioCanvasWorkspace",
        title: "Studio canvas workspace",
        symbols: &[
            "NodeGraph",
            "TimelineEditor",
            "DopeSheet",
            "CurveEditor",
            "Vec2Row",
            "Vec4Row",
            "WorkbenchTitlebar",
            "ReorderableList",
            "BezierCurve",
            "GradientRamp",
            "FrameHistoryBarChart",
            "ProfilerFlameGraph",
        ],
        viewport: [720, 540],
        fixture: None,
    },
    Story {
        path: "studio/code_editor.fret",
        id: "studio.code-editor",
        alias: "StudioCodeEditor",
        title: "Studio code editor",
        symbols: &[
            "CodeEditorRoot",
            "CodeEditorHeader",
            "CodeEditorFindBar",
            "CodeEditorBody",
            "CodeEditorViewport",
            "CodeEditorSurface",
            "CodeEditorLine",
            "CodeEditorGutter",
            "CodeEditorLineNumber",
            "CodeEditorFoldToggle",
            "CodeEditorDiagnosticRow",
            "CodeEditorMinimap",
            "CodeEditorStatusBar",
        ],
        viewport: [1120, 760],
        fixture: None,
    },
    Story {
        path: "studio/compound_scene_workbench.fret",
        id: "studio.compound-scene-workbench",
        alias: "StudioCompoundSceneWorkbench",
        title: "Orbital scene workbench",
        symbols: &[
            "ContextMenuPopupRoot",
            "ContextMenuTarget",
            "ContextMenuPopupContent",
            "ContextMenuSubmenu",
            "ContextMenuAction",
            "ContextMenuCheck",
            "ContextMenuRadio",
            "DockTabBarRoot",
            "DockTabBarStrip",
            "DockTabBarTab",
            "DockTabBarClose",
            "DockTabBarPanel",
            "DockTabBarTools",
            "InspectorSectionRoot",
            "InspectorSectionTrigger",
            "InspectorSectionTitle",
            "InspectorSectionTools",
            "InspectorSectionContent",
            "MenuBarRoot",
            "MenuBarMenu",
            "MenuBarTrigger",
            "MenuBarContent",
            "MenuBarItem",
            "PropertyRowRoot",
            "PropertyRowLabel",
            "PropertyRowMarker",
            "PropertyRowControl",
            "PropertyRowActions",
            "PropertyRowReason",
            "ToolStripRoot",
            "ToolStripGroup",
            "ToolStripItem",
            "ToolStripDivider",
            "ToolStripOverflow",
            "TreeOutlinerRoot",
            "TreeOutlinerViewport",
            "TreeOutlinerEntry",
            "TreeOutlinerColumns",
            "TreeOutlinerAccessories",
        ],
        viewport: [1440, 960],
        fixture: None,
    },
    Story {
        path: "studio/compound_material_workbench.fret",
        id: "studio.compound-material-workbench",
        alias: "StudioCompoundMaterialWorkbench",
        title: "Studio material and asset workbench",
        symbols: &[
            "AssetGridRoot",
            "AssetGridScroller",
            "AssetGridItems",
            "AssetGridEmpty",
            "AssetPickerPopoverRoot",
            "AssetPickerPopoverTrigger",
            "AssetPickerPopoverContent",
            "AssetPickerPopoverSearch",
            "AssetPickerPopoverResults",
            "AssetPickerPopoverOption",
            "AssetTileRoot",
            "AssetTilePreview",
            "AssetTileCaption",
            "AssetTileBadges",
            "ColorPickerPopoverRoot",
            "ColorPickerPopoverTrigger",
            "ColorPickerPopoverContent",
            "ColorPickerPopoverControls",
            "ColorPickerPopoverPlane",
            "ColorPickerPopoverContrast",
            "ColorPickerPopoverChannels",
            "ColorPickerPopoverSwatches",
            "CommandPaletteRoot",
            "CommandPaletteTrigger",
            "CommandPaletteContent",
            "CommandPaletteInput",
            "CommandPaletteResults",
            "CommandPaletteGroup",
            "CommandPaletteOption",
            "CommandPaletteShortcut",
            "LogConsoleRoot",
            "LogConsoleToolbar",
            "LogConsoleFilters",
            "LogConsoleViewport",
            "LogConsoleRow",
            "LogConsoleDetails",
            "StatusBarRoot",
            "StatusBarLabel",
            "StatusBarMetric",
            "StatusBarChord",
            "StatusBarTrailing",
            "WorkbenchTitlebarRoot",
            "WorkbenchTitlebarDragRegion",
            "WorkbenchTitlebarDocument",
            "WorkbenchTitlebarTools",
            "WorkbenchTitlebarActions",
        ],
        viewport: [1440, 960],
        fixture: None,
    },
    Story {
        path: "studio/editors.fret",
        id: "studio.editors",
        alias: "StudioEditors",
        title: "Studio asset and property editors",
        symbols: &[
            "AssetPickerPopover",
            "AssetPickerRow",
            "ColorPickerPopover",
            "ColorPickerPalette",
            "WorkbenchColorPicker",
            "PropertyGroup",
            "PropertyInspector",
            "WorkbenchInspector",
            "PreviewInspector",
            "PreviewAssetRow",
            "WorkbenchOutliner",
            "OutlinerRow",
            "TreeOutlinerRow",
            "WorkbenchOutlinerRow",
            "DataTable",
            "EntityReferenceField",
            "DopesheetEditor",
        ],
        viewport: [720, 1140],
        fixture: None,
    },
    Story {
        path: "studio/gradient_and_diff.fret",
        id: "studio.gradient_and_diff",
        alias: "StudioGradientAndDiff",
        title: "Studio gradient editor, curve preview and diff review",
        symbols: &[
            "GradientEditor",
            "GradientRampBar",
            "GradientStopToolbar",
            "CurveRampPreview",
            "CurvePreviewButton",
            "RampPreviewButton",
            "DiffStat",
            "InlineDiffHeader",
            "FileDiffHeader",
        ],
        viewport: [1280, 900],
        fixture: None,
    },
    Story {
        path: "studio/inspector_scale.fret",
        id: "studio.inspector-scale",
        alias: "StudioInspectorScale",
        title: "Inspector text scaling",
        symbols: &["PropertyInspector", "PropertyRow"],
        viewport: [720, 480],
        fixture: None,
    },
    Story {
        path: "studio/tools.fret",
        id: "studio.tools",
        alias: "StudioTools",
        title: "Studio commands and chrome",
        symbols: &[
            "MenuBar",
            "Breadcrumb",
            "IconButton",
            "ToggleButton",
            "CommandGroup",
            "CommandOption",
            "CommandPalette",
            "CommandSeparator",
            "ContextMenu",
            "Submenu",
            "SplitPanel",
            "CanvasEditors",
            "DevTools",
            "DevToolsElement",
            "StudioScrollArea",
            "LogRow",
        ],
        viewport: [720, 800],
        fixture: None,
    },
    Story {
        path: "studio/vector_scrub.fret",
        id: "studio.vector-scrub",
        alias: "StudioVectorScrub",
        title: "Vector scrubbing in a narrow inspector",
        symbols: &["Vec3Row"],
        viewport: [640, 320],
        fixture: None,
    },
    Story {
        path: "studio/viewport_and_layers.fret",
        id: "studio.viewport_and_layers",
        alias: "StudioViewportAndLayers",
        title: "Studio viewport overlay, layers, keybindings and masonry assets",
        symbols: &[
            "ViewportOverlay",
            "ViewportStatsPill",
            "GizmoBar",
            "LayerStack",
            "LayerStackHeader",
            "LayerRow",
            "KeybindingEditor",
            "KeybindingRow",
            "KeybindingConflictBadge",
            "AssetGrid",
            "StudioHueRing",
            "StudioSpinner",
            "WorkbenchColorPicker",
        ],
        viewport: [1280, 960],
        fixture: None,
    },
    Story {
        path: "studio/gallery.fret",
        id: "studio.gallery",
        alias: "StudioGallery",
        title: "Studio component gallery",
        symbols: &["Gallery"],
        viewport: [1152, 820],
        fixture: None,
    },
    Story {
        path: "studio/workspace.fret",
        id: "studio.workspace",
        alias: "StudioWorkspace",
        title: "Studio workspace",
        symbols: &[
            "DockTabBar",
            "ToolStrip",
            "TreeOutliner",
            "AssetGrid",
            "AssetTile",
            "InspectorSection",
            "Vec3Row",
            "PropertyRow",
            "ScrubNumber",
            "ColorField",
            "AssetReferenceField",
            "LogConsole",
            "StatusBar",
        ],
        viewport: [672, 560],
        fixture: Some("studio.workspace"),
    },
];
const APP_MANIFEST: &str = r#"
[package]
name = "registry_stories_app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/stories" = { path = "../registries/stories" }

[exports]
"." = "src/main.fret"
"#;

fn collect_files(directory: &Path, paths: &mut Vec<String>) {
    let entries = fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", directory.display()));
    for entry in entries {
        let entry = entry.expect("registry directory entry");
        let path = entry.path();
        if entry.file_type().expect("registry file type").is_dir() {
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
    let mut paths = Vec::new();
    collect_files(&repo_root().join(REGISTRY), &mut paths);
    for (_, package) in DEPENDENCIES {
        collect_files(&repo_root().join("registries").join(package), &mut paths);
    }
    for path in paths {
        let bytes = fs::read(repo_root().join(&path))
            .unwrap_or_else(|error| panic!("failed to read {path}: {error}"));
        package_fs.insert_bytes(path, bytes);
    }
    package_fs
}

#[derive(Debug, PartialEq, Eq)]
enum HeaderValue {
    Number(u32),
    Text(String),
    Symbols(Vec<String>),
    Viewport([u32; 2]),
}

// The compiler's test target has no JSON dependency. Parse the catalog's closed JSON schema.
struct HeaderJson<'a>(&'a str);

impl HeaderJson<'_> {
    fn take(&mut self, token: char) -> bool {
        self.0 = self.0.trim_start_matches([' ', '\t', '\r', '\n']);
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: char) -> Result<(), String> {
        self.take(token)
            .then_some(())
            .ok_or_else(|| format!("expected {token:?}"))
    }

    fn next_char(&mut self) -> Option<char> {
        let mut chars = self.0.chars();
        let ch = chars.next()?;
        self.0 = chars.as_str();
        Some(ch)
    }

    fn hex_escape(&mut self) -> Option<u16> {
        let (digits, rest) = self.0.split_at_checked(4)?;
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        self.0 = rest;
        u16::from_str_radix(digits, 16).ok()
    }

    fn unicode_escape(&mut self) -> Option<char> {
        let first = self.hex_escape()?;
        let second = if (0xd800..=0xdbff).contains(&first) {
            self.0 = self.0.strip_prefix("\\u")?;
            Some(self.hex_escape()?)
        } else {
            None
        };
        char::decode_utf16(std::iter::once(first).chain(second))
            .next()?
            .ok()
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut value = String::new();
        while let Some(ch) = self.next_char() {
            value.push(match ch {
                '"' => return Ok(value),
                '\\' => match self.next_char() {
                    Some(ch @ ('"' | '\\' | '/')) => ch,
                    Some('b') => '\u{8}',
                    Some('f') => '\u{c}',
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some('u') => self.unicode_escape().ok_or("invalid Unicode escape")?,
                    _ => return Err("invalid JSON escape".into()),
                },
                '\0'..='\u{1f}' => return Err("unescaped control in JSON string".into()),
                _ => ch,
            });
        }
        Err("unterminated JSON string".into())
    }

    fn number(&mut self) -> Result<u32, String> {
        self.0 = self.0.trim_start_matches([' ', '\t', '\r', '\n']);
        let length = self.0.bytes().take_while(u8::is_ascii_digit).count();
        let (digits, rest) = self.0.split_at(length);
        if digits.len() > 1 && digits.starts_with('0') {
            return Err("leading zero in JSON integer".into());
        }
        self.0 = rest;
        digits
            .parse()
            .map_err(|_| "expected unsigned JSON integer".into())
    }

    fn symbols(&mut self) -> Result<Vec<String>, String> {
        self.expect('[')?;
        let mut symbols = Vec::new();
        if !self.take(']') {
            loop {
                symbols.push(self.string()?);
                if self.take(']') {
                    break;
                }
                self.expect(',')?;
            }
        }
        Ok(symbols)
    }

    fn viewport(&mut self) -> Result<[u32; 2], String> {
        self.expect('[')?;
        let width = self.number()?;
        self.expect(',')?;
        let height = self.number()?;
        self.expect(']')?;
        Ok([width, height])
    }

    fn parse(mut self) -> Result<BTreeMap<String, HeaderValue>, String> {
        self.expect('{')?;
        let mut fields = BTreeMap::new();
        loop {
            let name = self.string()?;
            self.expect(':')?;
            let value = match name.as_str() {
                "schema" => HeaderValue::Number(self.number()?),
                "title" | "fixture" => HeaderValue::Text(self.string()?),
                "symbols" => HeaderValue::Symbols(self.symbols()?),
                "viewport" => HeaderValue::Viewport(self.viewport()?),
                _ => return Err(format!("unexpected story metadata field {name:?}")),
            };
            if fields.insert(name.clone(), value).is_some() {
                return Err(format!("duplicate story metadata field {name:?}"));
            }
            if self.take('}') {
                break;
            }
            self.expect(',')?;
        }
        if !self.0.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
            return Err("trailing input after JSON object".into());
        }
        Ok(fields)
    }
}

fn assert_story_metadata(json: &str, story: &Story, module: &str) {
    use HeaderValue::{Number, Symbols, Text, Viewport};

    let mut expected = BTreeMap::from([
        ("schema".into(), Number(1)),
        ("title".into(), Text(story.title.into())),
        (
            "symbols".into(),
            Symbols(story.symbols.iter().map(|&symbol| symbol.into()).collect()),
        ),
        ("viewport".into(), Viewport(story.viewport)),
    ]);
    if let Some(fixture) = story.fixture {
        expected.insert("fixture".into(), Text(fixture.into()));
    }
    let actual = HeaderJson(json)
        .parse()
        .unwrap_or_else(|error| panic!("{module}: invalid story header: {error}"));
    assert_eq!(actual, expected, "{module} story metadata");
}

fn assert_catalog_aliases(index: &Module) {
    let mut actual = BTreeMap::new();
    let mut workbenches = BTreeMap::new();
    for reexport in index.reexports() {
        assert!(
            reexport
                .visibility()
                .is_some_and(|export| !export.is_package())
        );
        let source = reexport.source().expect("story re-export source");
        let path = decode_string_literal(source.text()).expect("story module path");
        for item in reexport
            .selection()
            .expect("story re-export selection")
            .items()
        {
            let name = item.name().expect("story export name");
            let Some(alias) = item.alias() else {
                assert!(
                    workbenches
                        .insert(path.clone(), name.syntax().text().to_owned())
                        .is_none()
                );
                continue;
            };
            let alias = alias.syntax().text().to_owned();
            assert_eq!(name.syntax().text(), "Story", "{alias} in {path}");
            assert!(
                actual.insert(alias, path.clone()).is_none(),
                "duplicate re-export in {path}"
            );
        }
    }
    assert_eq!(
        workbenches,
        WORKBENCHES
            .into_iter()
            .map(|(path, name)| (format!("./{path}"), name.to_owned()))
            .collect()
    );
    let expected = STORIES
        .iter()
        .map(|story| (story.alias.to_owned(), format!("./{}", story.path)))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(actual, expected, "root story aliases");
}

#[test]
fn story_inventory_exports_metadata_and_format_are_canonical() {
    let registry = repo_root().join(REGISTRY);
    let mut paths = Vec::new();
    collect_files(&registry, &mut paths);
    let actual_modules = paths
        .iter()
        .filter(|path| path.ends_with(".fret"))
        .map(|path| {
            path.strip_prefix("registries/stories/")
                .expect("story path")
        })
        .collect::<BTreeSet<_>>();
    let sources = STORIES
        .iter()
        .map(|story| (story.path, Some(story)))
        .chain(
            CONSUMER_HELPERS
                .into_iter()
                .map(|(_, path)| path)
                .chain(INTERNAL_MODULES)
                .chain(["index.fret"])
                .map(|path| (path, None)),
        )
        .collect::<BTreeMap<_, _>>();
    assert_eq!(sources.len(), 60);
    let expected_modules = sources
        .keys()
        .map(|path| format!("src/{path}"))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        actual_modules,
        expected_modules.iter().map(String::as_str).collect()
    );

    let manifest = fs::read_to_string(registry.join(MANIFEST_FILENAME)).expect("stories manifest");
    let (manifest, _, diagnostics) = parse_manifest(&registry_fs(), REGISTRY, &manifest, None);
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    let manifest = manifest.expect("valid stories manifest");
    assert_eq!(manifest.name(), "@fret_ui/stories");
    assert_eq!(manifest.role(), PackageRole::Library);
    let expected_version: [u16; 3] = [
        env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap(),
        env!("CARGO_PKG_VERSION_MINOR").parse().unwrap(),
        env!("CARGO_PKG_VERSION_PATCH").parse().unwrap(),
    ];
    assert_eq!(manifest.version(), expected_version);
    assert_eq!(
        manifest
            .dependencies()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        DEPENDENCIES.map(|(name, _)| name)
    );
    for (name, package) in DEPENDENCIES {
        assert_eq!(
            manifest.dependencies()[name].path(),
            Some(format!("../{package}").as_str())
        );
    }
    let expected_exports: BTreeMap<_, _> = STORIES
        .iter()
        .map(|story| story.path)
        .filter(|path| !WORKBENCHES.iter().any(|(root_only, _)| root_only == path))
        .chain(["index.fret"])
        .map(|path| (path, path))
        .chain(CONSUMER_HELPERS)
        .map(|(export, path)| (format!("./{export}"), format!("src/{path}")))
        .chain([(".".to_owned(), "src/index.fret".to_owned())])
        .collect();
    assert_eq!(manifest.exports(), &expected_exports);

    for (path, story) in sources {
        let module = format!("src/{path}");
        let source = read_source(registry.join(&module))
            .unwrap_or_else(|error| panic!("failed to read {module}: {error}"));
        let headers = source
            .lines()
            .filter(|line| line.trim_start().starts_with(STORY_HEADER))
            .count();
        assert_eq!(
            headers,
            usize::from(story.is_some()),
            "{module} story header count"
        );
        let body = if let Some(story) = story {
            let (metadata, body) = source.split_once('\n').expect("story metadata line");
            let json = metadata
                .strip_prefix(STORY_HEADER)
                .unwrap_or_else(|| panic!("{module} must start with a story header"));
            assert_story_metadata(json, story, &module);
            assert_eq!(
                body.lines()
                    .filter(|line| line.starts_with("@story("))
                    .collect::<Vec<_>>(),
                [format!("@story(\"{}\")", story.id)],
                "{module}"
            );

            // Until the formatter follow-up preserves leading catalog comments, format the module body.
            body
        } else {
            assert!(!source.contains("@story("), "{module}");
            &source
        };
        assert!(body.starts_with("@fret(1)\n"), "{module} version header");
        let formatted = format_source(&source)
            .unwrap_or_else(|error| panic!("failed to format {module}: {error}"));
        assert_eq!(formatted, source, "{module} full-file canonical formatting");

        let parsed = fret_syntax::parse(&source);
        assert!(parsed.is_ok(), "{module}: {:#?}", parsed.diagnostics());
        let ast = Module::cast(parsed.root()).expect("story module AST");
        if path == "index.fret" {
            assert_catalog_aliases(&ast);
        } else if story.is_some() {
            let component = ast
                .components()
                .find(|component| {
                    component
                        .name()
                        .is_some_and(|name| name.syntax().text() == "Story")
                })
                .unwrap_or_else(|| panic!("{module} lacks a Story component"));
            assert!(
                component
                    .visibility()
                    .is_some_and(|export| !export.is_package()),
                "{module} must export Story"
            );
        }
    }
}

#[test]
fn stories_library_compiles_cleanly() {
    let output = compile_clean(&registry_fs(), REGISTRY);
    assert!(output.fretb.is_none(), "{REGISTRY} must be a library");
}

#[test]
fn all_catalog_stories_link_into_a_verified_app_bundle() {
    let mut package_fs = registry_fs();
    let mut source = String::from(
        "@fret(1)\n\
         import \"@fret_ui/stories\" as stories\n\
         import { GalleryCommandPalette } from \"@fret_ui/stories/app/_command_palette.fret\"\n\
         export component Catalog() {\n    col(w: 100vw) {\n",
    );
    for story in &STORIES {
        writeln!(source, "        stories::{}()", story.alias).expect("write harness story");
    }
    source.push_str("        GalleryCommandPalette(show_trigger: true)\n    }\n}\n");
    package_fs.insert_text("stories_app/fret.toml", APP_MANIFEST);
    package_fs.insert_text("stories_app/src/main.fret", source);

    let output = compile_clean(&package_fs, "stories_app");
    let snapshot = output.abi_snapshot.expect("story catalog App ABI");
    let bytes = output.fretb.expect("linked story catalog bundle");
    let (header, sections) = verify_fretb_envelope(
        &bytes,
        Some(snapshot.host_schema_hash),
        &CompileOptions::default().mount_profile,
        blake3_128_domain,
        |_, _| false,
    )
    .expect("verified story catalog envelope");
    assert_eq!(header.role, BundleRole::App);
    assert_eq!(header.binding_hash, snapshot.host_schema_hash);
    assert_eq!(header.presentation_hash, snapshot.presentation_hash);

    let section = |kind| {
        sections
            .iter()
            .flatten()
            .find(|section| section.kind == kind)
            .unwrap_or_else(|| panic!("missing {kind:?} section"))
            .slice(&bytes)
            .expect("verified section bytes")
    };
    let bus = verify_host_bus_bindings(section(SectionKind::HostBusBindings))
        .expect("verified story catalog host bus");
    assert!(bus.header.control_wrap_count > 0);
    let (dag_count, _) =
        verify_flat_expr_dag_directory(section(SectionKind::FlatExprDag), header.role)
            .expect("verified story catalog expression DAG directory");
    assert!(dag_count > 0);

    for story in &STORIES {
        let path = format!("{REGISTRY}/src/{}", story.path);
        assert!(
            output.node_sources.iter().any(|node| node.path == path),
            "{} did not contribute nodes to the bundle",
            story.id,
        );
    }
}
