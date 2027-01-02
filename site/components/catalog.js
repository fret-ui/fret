// Curated 27 Component Library pages covering 100+ official @fret_ui/{app,studio,game} components.
// API tables (props, types, defaults, events, slots, parts) are hydrated dynamically from ./api-reference.json.

export const KIT_META = {
  app: {label: 'App Kit', pkg: '@fret_ui/app'},
  studio: {label: 'Studio Kit', pkg: '@fret_ui/studio'},
  game: {label: 'Game & HUD Kit', pkg: '@fret_ui/game'},
};

export const CATALOG = [
  // =========================================================================
  // APP KIT (14 pages)
  // =========================================================================
  {
    id: 'button',
    kit: 'app',
    shortTitle: 'Button & Actions',
    title: 'Button, IconButton, ButtonGroup & ActionBar',
    summary: 'Trigger primary, secondary, outline, ghost, and destructive actions with loading states, attached button groups, and sticky action bars.',
    components: ['Button', 'IconButton', 'ButtonGroup', 'ActionBar'],
    aliases: ['cta', 'submit', 'toolbar', 'press', 'trigger', 'hold'],
    keyboard: [
      ['Space / Enter', 'Activate focused button'],
      ['Tab / Shift+Tab', 'Move focus across buttons and groups'],
      ['Escape', 'Cancel hold-to-confirm press if enabled'],
    ],
    a11y: [
      'Backed by headless::Button with native AccessKit Button role and pressed/disabled state projection.',
      'IconButton requires an explicit a11y_label so screen readers announce icon-only triggers.',
      'Focus-visible rings adapt automatically in High Contrast mode.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app
import { Icon, Icons } from "@fret_ui/icons"

export component Toolbar() {
    state deploys: Int = 0
    app::ButtonGroup(attached: true, label: "Deploy actions") {
        app::Button(label: f"Deploy ({deploys})", variant: .Solid) {
            fill prefix {
                Icon(glyph: $Icons.play, size: 14dp, a11y: .decorative)
            }
            on activate => set deploys = deploys + 1
        }
        app::IconButton(icon: $Icons.settings, a11y_label: "Settings", variant: .Outline)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

// Override exported parts or apply a scoped @theme patch without forking the control.
app::Button(label: "Custom CTA", variant: .Solid) {
    override part trigger {
        radius: 999dp
        when .pressed { transform: { scale_x: 0.97, scale_y: 0.97 } }
    }
    override part caption {
        font_weight: 650
    }
}`,
    host: `use fret_data::UiValue;
use fret_host::{AppHost, HostConfig, LiveMount};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = HostConfig::new("Button Demo", 960, 640);
    AppHost::with_mount(config, |(tree, store, controls)| {
        let deploys = store.path("app.deploys");
        store.set(deploys, UiValue::Int(0));
        LiveMount::from_source(tree, store, controls, include_str!("toolbar.fret"), "Toolbar")
    })?
    .on_action(|ctx, published| {
        if published.action.name == "deploy" {
            let path = ctx.ui.store.path("app.deploys");
            let next = match ctx.ui.store.get(path) {
                Some(UiValue::Int(n)) => n + 1,
                _ => 1,
            };
            ctx.ui.store.set(path, UiValue::Int(next));
        }
    })
    .run(())?;
    Ok(())
}`,
  },
  {
    id: 'inputs',
    kit: 'app',
    shortTitle: 'Inputs & Fields',
    title: 'Input, TextArea, PasswordInput, SearchInput, PinInput & Field',
    summary: 'Single-line, multi-line, secret, search, and segmented OTP/PIN text editors with full native IME, clipboard, and validation states.',
    components: ['Input', 'TextArea', 'PasswordInput', 'SearchInput', 'PinInput', 'Field'],
    aliases: ['text', 'textbox', 'form', 'otp', 'secret', 'ime', 'validation'],
    keyboard: [
      ['Arrows / Home / End', 'Move caret; hold Shift to extend selection'],
      ['Ctrl/⌘ + C / V / X / A', 'Native clipboard copy, paste, cut, and select all'],
      ['Enter', 'Emit submit() on Input, SearchInput, and PasswordInput'],
      ['Backspace', 'Step backward across PinInput segments'],
    ],
    a11y: [
      'Uses Fret native text editing with full CJK/IME preedit composition and cursor-rect reporting.',
      'Field associates label, description, and error text directly with the AccessKit text-input node.',
      'PasswordInput masks glyphs while exposing an accessible reveal toggle.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

export component SignInForm() {
    state email: String = ""
    state password: String = ""
    state code: String = ""
    col(gap: $app::AppTokens.space.md) {
        app::Input(label: "Work email", placeholder: "you@studio.dev", required: true, value <=> email)
        app::PasswordInput(label: "Password", value <=> password)
        app::PinInput(label: "2FA code", length: 6, separator_at: 3, value <=> code)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::Input(label: "Project key", value <=> project_key) {
    override part frame {
        radius: $app::AppTokens.radius.sm
        when .focus_visible {
            outline: { width: 2dp, offset: 2dp, color: $app::AppTokens.accent.primary }
        }
    }
}`,
    host: `use fret_data::UiValue;
use fret_host::{AppHost, HostConfig, LiveMount};

// Bind form fields via extern paths and handle submissions in AppHost::on_action:
let host = AppHost::with_mount(HostConfig::new("Sign In", 640, 480), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("signin.fret"), "SignInForm")
})?
.on_action(|ctx, published| {
    if published.action.name == "auth.submit" {
        let email_path = ctx.ui.store.path("auth.email");
        if let Some(UiValue::String(email)) = ctx.ui.store.get(email_path) {
            println!("Authenticating {email}");
        }
    }
});`,
  },
  {
    id: 'toggles',
    kit: 'app',
    shortTitle: 'Toggles & Choices',
    title: 'Checkbox, CheckboxGroup, Switch, RadioGroup, Toggle & SegmentedControl',
    summary: 'Boolean switches, tri-state checkboxes, radio groups, toggle strips, and animated segmented controls with roving focus.',
    components: ['Checkbox', 'CheckboxGroup', 'Switch', 'RadioGroup', 'Toggle', 'ToggleGroup', 'SegmentedControl'],
    aliases: ['boolean', 'radio', 'check', 'segmented', 'choice', 'option'],
    keyboard: [
      ['Space', 'Toggle focused Checkbox, Switch, or Toggle button'],
      ['Arrow Keys', 'Move selection across RadioGroup and SegmentedControl'],
      ['Home / End', 'Jump to first or last choice in a group'],
    ],
    a11y: [
      'Checkbox supports indeterminate (null) state and CheckboxGroup select-all orchestration.',
      'RadioGroup and SegmentedControl implement WAI-ARIA radiogroup roving tabindex.',
      'Switch exposes ARIA switch semantics with smooth RTL-aware thumb animation.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

const modes: List<app::ChoiceItem> = [
    { id: 1u64, label: "Preview" },
    { id: 2u64, label: "Split" },
    { id: 3u64, label: "Code" },
]

export component Preferences() {
    state auto_save: Bool = true
    state mode: RowKey? = 1u64
    col(gap: $app::AppTokens.space.md) {
        app::Switch(label: "Auto-save on reload", checked <=> auto_save, block: true)
        app::SegmentedControl(items: modes, selected <=> mode, label: "View mode")
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::Switch(label: "High precision", checked <=> precision) {
    override part track {
        radius: 999dp
        when .checked { bg: $app::AppTokens.status.success_solid }
    }
}`,
    host: `use fret_data::UiValue;

// Persist toggle changes straight through DataStore paths:
let path = store.path("prefs.auto_save");
store.set(path, UiValue::Bool(true));`,
  },
  {
    id: 'sliders',
    kit: 'app',
    shortTitle: 'Sliders & Numeric',
    title: 'Slider, RangeSlider, Rating & NumberField',
    summary: 'Continuous and stepped value sliders, dual-thumb range selectors, half-star ratings, and validated numeric steppers.',
    components: ['Slider', 'RangeSlider', 'Rating', 'NumberField'],
    aliases: ['range', 'number', 'stepper', 'stars', 'volume', 'numeric'],
    keyboard: [
      ['Left / Down', 'Decrement value by step'],
      ['Right / Up', 'Increment value by step'],
      ['PageUp / PageDown', 'Adjust value by large step'],
      ['Home / End', 'Jump directly to min or max bound'],
    ],
    a11y: [
      'Backed by headless::Slider with continuous pointer drag capture and min/max/now AccessKit announcements.',
      'RangeSlider exposes independent focusable lower and upper thumbs with collision clamping.',
      'Rating supports half-star precision and optional clear-on-reclick.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

export component AudioControls() {
    state gain: Number = 70.0
    state clip: List<Number> = [15.0, 85.0]
    state stars: Number = 4.5
    col(gap: $app::AppTokens.space.md) {
        app::Slider::<Number>(value <=> gain, min: 0.0, max: 100.0, label: "Gain")
        app::RangeSlider(value <=> clip, min: 0.0, max: 100.0, label: "Clip range")
        app::Rating(value <=> stars, allow_half: true)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::Slider::<Number>(value <=> gain, min: 0.0, max: 100.0, label: "Gain") {
    override part fill { bg: $app::AppTokens.accent.primary }
    override part thumb {
        border: { width: 2dp, color: $app::AppTokens.accent.primary }
    }
}`,
    host: `use fret_data::UiValue;

// Read or push tabular numeric state directly in your audio or engine tick:
let gain_path = store.path("audio.gain");
let gain = match store.get(gain_path) {
    Some(UiValue::Number(v)) => *v,
    _ => 70.0,
};`,
  },
  {
    id: 'select',
    kit: 'app',
    shortTitle: 'Select & Combobox',
    title: 'Select, Combobox, Autocomplete & TagInput',
    summary: 'Portal-positioned dropdown selectors, live-filtering comboboxes, and multi-value tag inputs with removable chips.',
    components: ['Select', 'Autocomplete', 'ComboboxRoot', 'TagInput'],
    aliases: ['dropdown', 'listbox', 'chips', 'tags', 'filter', 'search'],
    keyboard: [
      ['Enter / Space / Down', 'Open popup listbox'],
      ['Up / Down', 'Move highlighted option'],
      ['Enter', 'Commit highlighted option'],
      ['Escape', 'Close popup and restore focus to trigger'],
    ],
    a11y: [
      'Popup content mounts into a portal layer with automatic viewport flip and collision clamping.',
      'Uses active-descendant tracking so focus stays on the search input while traversing filtered options.',
      'TagInput announces chip additions and removals cleanly.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

const engines: List<app::ChoiceItem> = [
    { id: 1u64, label: "WebGPU" },
    { id: 2u64, label: "Vulkan" },
    { id: 3u64, label: "Metal" },
]

export component BackendPicker() {
    state selected: RowKey? = 1u64
    state tags: List<RowKey> = [1u64, 3u64]
    col(gap: $app::AppTokens.space.md) {
        app::Select::<RowKey>(options: engines, value <=> selected, label: "Renderer")
        app::TagInput(items: engines, value <=> tags, label: "Enabled targets")
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::Select::<RowKey>(options: engines, value <=> selected, label: "Renderer") {
    override part trigger {
        radius: $app::AppTokens.radius.md
    }
}`,
    host: `use fret_data::UiValue;

// Map RowKey selections back to Rust domain enums via DataStore:
let backend_path = store.path("settings.backend");
store.set(backend_path, UiValue::RowKey(1));`,
  },
  {
    id: 'datetime',
    kit: 'app',
    shortTitle: 'Date & Time',
    title: 'DatePicker, TimePicker, Calendar & DateTimePicker',
    summary: 'Segmented civil date/time fields and interactive month calendar grids backed by jiff civil date math in fret-datetime.',
    components: ['Calendar', 'DatePicker', 'TimePicker', 'DateTimePicker', 'DateField'],
    aliases: ['calendar', 'schedule', 'clock', 'month', 'date', 'time'],
    keyboard: [
      ['Left / Right', 'Move between date/time segments or calendar days'],
      ['Up / Down', 'Increment segment value or move by week in Calendar'],
      ['PageUp / PageDown', 'Navigate previous / next month'],
      ['Enter / Space', 'Select focused calendar day or time slot'],
    ],
    a11y: [
      'Calendar renders a full ARIA grid with weekday headers and spoken full-date labels.',
      'DatePicker and TimePicker expose spinbutton segments for keyboard-first entry.',
      'Host civil-date logic stays isolated in kits/fret-datetime (no chrono in core).',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

export component SchedulePicker(calendar: app::CalendarView, time: app::TimePickerView) {
    state chosen_time: String = "14:30:00"
    row(gap: $app::AppTokens.space.lg, align_y: .start) {
        app::Calendar(view: calendar)
        app::TimePicker(view: time, label: "Window", show_slots: true, embedded: true) {
            on select_slot(val) => set chosen_time = val
        }
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::Calendar(view: calendar) {
    override part root {
        bg: $app::AppTokens.surface.raised
        border: { width: 1px, color: $app::AppTokens.border.subtle }
    }
}`,
    host: `use fret_datetime::DateTimeMount;

// Publish localized CalendarView & TimePickerView projections via fret-datetime:
let mut dt = DateTimeMount::new();
dt.publish_calendar(&mut store, "schedule.calendar");`,
  },
  {
    id: 'overlays',
    kit: 'app',
    shortTitle: 'Overlays & Modals',
    title: 'Dialog, ConfirmDialog, Popover, Tooltip, Sheet & ActionSheet',
    summary: 'Modal dialogs, destructive confirmations, edge-docked sheets, mobile action sheets, anchored popovers, and hover/focus tooltips.',
    components: ['Dialog', 'ConfirmDialog', 'Popover', 'Tooltip', 'Sheet', 'ActionSheet'],
    aliases: ['modal', 'drawer', 'popup', 'alertdialog', 'hovercard', 'scrim'],
    keyboard: [
      ['Tab / Shift+Tab', 'Trapped cleanly inside open Dialog, Sheet, and ActionSheet'],
      ['Escape', 'Dismiss topmost overlay and restore focus to its trigger'],
      ['Enter / Space', 'Activate trigger or confirm primary modal button'],
    ],
    a11y: [
      'Modal overlays trap keyboard focus and mark background content inert.',
      'TooltipProvider coordinates warm hover delays and instant Escape dismissal.',
      'Sheet and ActionSheet respect safe-area insets and RTL inline edges (.Start / .End).',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

export component PublishModal() {
    state open: Bool = false
    app::DialogRoot(open <=> open) {
        app::DialogTrigger(label: "Publish release")
        app::DialogContent(close_label: "Close") {
            app::DialogHeader() {
                app::DialogTitle(title: "Publish v1.0.0?")
                app::DialogDescription(description: "Upload signed bundle to the registry.")
            }
            app::DialogFooter() {
                app::DialogClose(label: "Cancel")
                app::Button(label: "Publish", variant: .Solid) {
                    on activate => set open = false
                }
            }
        }
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::DialogContent(close_label: "Close") {
    override part content {
        radius: $app::AppTokens.radius.lg
        border: { width: 1px, color: $app::AppTokens.border.strong }
    }
}`,
    host: `use fret_data::UiValue;

// Toggle overlay open state from host commands without remounting:
let open_path = store.path("ui.publish_dialog_open");
store.set(open_path, UiValue::Bool(true));`,
  },
  {
    id: 'menus',
    kit: 'app',
    shortTitle: 'Menus & Menubar',
    title: 'DropdownMenu, ContextMenu, Menubar & NavigationMenu',
    summary: 'Desktop menubars, button-anchored dropdowns, right-click context menus, nested submenus, checkable items, and shortcut hints.',
    components: ['DropdownMenuRoot', 'ContextMenu', 'Menubar', 'NavigationMenu'],
    aliases: ['menu', 'submenu', 'right-click', 'popup', 'shortcuts'],
    keyboard: [
      ['Up / Down', 'Move highlight through menu items'],
      ['Right / Left', 'Open/close nested submenus or switch Menubar menus'],
      ['Shift+F10', 'Open ContextMenu from keyboard focus'],
      ['Escape', 'Dismiss active menu level and restore focus'],
    ],
    a11y: [
      'Full WAI-ARIA menu, menubar, menuitemcheckbox, and menuitemradio semantics.',
      'Safe-triangle hover corridor prevents accidental submenu dismissal while moving diagonally.',
      'Shortcut annotations render with platform-aware modifier symbols.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app
import { Icons } from "@fret_ui/icons"

export component ActionsMenu() {
    state open: Bool = false
    state grid: Bool = true
    app::DropdownMenuRoot(open <=> open) {
        app::DropdownMenuTrigger(label: "Actions")
        app::DropdownMenuContent() {
            app::DropdownMenuItem(label: "Duplicate", icon: $Icons.copy, shortcut: "Ctrl+D")
            app::DropdownMenuCheckboxItem(label: "Show Grid", checked <=> grid)
            app::DropdownMenuSeparator()
            app::DropdownMenuItem(label: "Delete", variant: .Destructive)
        }
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::DropdownMenuContent() {
    override part content {
        bg: $app::AppTokens.surface.overlay
        radius: $app::AppTokens.radius.md
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

let host = AppHost::with_mount(HostConfig::new("Menus", 960, 640), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("menus.fret"), "ActionsMenu")
})?
.on_action(|_ctx, published| {
    if published.action.name == "menu.duplicate" {
        // Dispatch command into your app's undo/redo command stack
    }
});`,
  },
  {
    id: 'tabs',
    kit: 'app',
    shortTitle: 'Tabs & Workspace Tabs',
    title: 'Tabs, TabBar & TabPanel (IDE Workspace Tabs)',
    summary: 'Standard animated tablists plus full IDE-grade closable, pinned, dirty-indicator, and overflow-menu workspace document tabs.',
    components: ['Tabs', 'TabBar', 'TabPanel'],
    aliases: ['workspace', 'document', 'closable', 'pinned', 'dirty', 'ide'],
    keyboard: [
      ['Left / Right', 'Traverse tabs in horizontal tablists'],
      ['Home / End', 'Jump to first or last tab'],
      ['Middle-Click', 'Close closable workspace tabs without shifting focus'],
    ],
    a11y: [
      'WAI-ARIA tablist, tab, and tabpanel roles with automatic aria-selected and controls wiring.',
      'Pinned tabs disable close triggers while preserving dirty-dot status announcements.',
      'Sliding active indicator respects prefers-reduced-motion automatically.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app
import { Icons } from "@fret_ui/icons"

export component EditorTabs(tabs: List<app::WorkspaceTab>, inout active: RowKey?) {
    app::TabPanel(tabs: tabs, active <=> active, variant: .Tab) {
        on close(id) => emit close_document(id)
        // Active document body renders inside default slot
        text(f"Active buffer #{active ?? 1u64}")
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::TabBar(tabs: docs, active <=> active_doc, variant: .Underline) {
    override part bar {
        bg: $app::AppTokens.surface.elevated
    }
}`,
    host: `use fret_data::UiValue;
use fret_host::{AppHost, HostConfig, LiveMount};

let host = AppHost::with_mount(HostConfig::new("Workspace", 1024, 680), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("tabs.fret"), "EditorTabs")
})?
.on_action(|ctx, published| {
    if published.action.name == "workspace.close_tab" {
        let active_path = ctx.ui.store.path("workspace.active_tab");
        ctx.ui.store.set(active_path, UiValue::RowKey(1));
    }
});`,
  },
  {
    id: 'disclosure',
    kit: 'app',
    shortTitle: 'Disclosure & Steppers',
    title: 'Accordion, Collapsible, Stepper, Carousel & Sortable',
    summary: 'Animated disclosure sections, multi-step workflow indicators, keyboard-driven slide carousels, and reorderable sortable lists.',
    components: ['Accordion', 'Collapsible', 'Stepper', 'Carousel', 'SortableList'],
    aliases: ['faq', 'expand', 'wizard', 'steps', 'slider', 'reorder', 'drag'],
    keyboard: [
      ['Enter / Space', 'Expand or collapse focused Accordion / Collapsible header'],
      ['Left / Right', 'Navigate Carousel slides or horizontal Stepper steps'],
      ['Space + Arrows', 'Pick up and reorder items in SortableList'],
    ],
    a11y: [
      'Accordion exposes proper heading levels and aria-expanded states.',
      'Carousel announces slide index changes and supports pause/resume controls.',
      'SortableList provides full keyboard drag-and-drop parity without requiring a mouse.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

const steps: List<app::StepItem> = [
    { id: 1u64, label: "Configure" },
    { id: 2u64, label: "Build" },
    { id: 3u64, label: "Deploy" },
]

export component SetupFlow() {
    state current: RowKey? = 1u64
    app::Stepper(steps: steps, current: current) {
        on request_step(step) => set current = step
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::Accordion::<RowKey>(items: faqs, expanded <=> open_id) {
    override part root {
        radius: $app::AppTokens.radius.md
    }
}`,
    host: `use fret_data::UiValue;
use fret_host::{AppHost, HostConfig, LiveMount};

// Validate wizard transitions on the host before advancing step index:
let host = AppHost::with_mount(HostConfig::new("Setup", 800, 560), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("setup.fret"), "SetupFlow")
})?
.on_action(|ctx, published| {
    if published.action.name == "wizard.next" {
        let path = ctx.ui.store.path("wizard.step");
        let next = match ctx.ui.store.get(path) {
            Some(UiValue::RowKey(id)) => (id + 1).min(3),
            _ => 2,
        };
        ctx.ui.store.set(path, UiValue::RowKey(next));
    }
});`,
  },
  {
    id: 'adaptive-shell',
    kit: 'app',
    shortTitle: 'Adaptive App Shell',
    title: 'AppShell, AppSidebar, NavigationRail & BottomNavBar',
    summary: 'Breakpoint-driven responsive shell that morphs seamlessly across mobile BottomNavBar (390px), tablet NavigationRail (768px), and desktop AppSidebar (1280px).',
    components: ['AppShell', 'AppSidebar', 'NavigationRail', 'BottomNavBar', 'SidebarProvider'],
    aliases: ['responsive', 'layout', 'navigation', 'mobile', 'sidebar', 'rail', 'drawer'],
    keyboard: [
      ['Tab / Shift+Tab', 'Move between primary navigation landmark and main pane'],
      ['Up / Down / Left / Right', 'Traverse sidebar, rail, or bottom navigation destinations'],
      ['Escape', 'Close compact navigation drawer'],
    ],
    a11y: [
      'Uses container/viewport breakpoints (window_size_class) with zero JS resize hacks.',
      'Preserves navigation state across 390px -> 768px -> 1280px viewport transitions without remounting.',
      'Applies safe-area bottom and inline padding automatically on mobile form factors.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app
import { Icons } from "@fret_ui/icons"

const nav: List<app::AppNavItem> = [
    { id: 1u64, label: "Home", icon: $Icons.home },
    { id: 2u64, label: "Inbox", icon: $Icons.info, badge_count: 6 },
    { id: 3u64, label: "Settings", icon: $Icons.settings },
]

export component Shell() {
    state active: RowKey? = 1u64
    app::AppShell(w: $view.w, h: $view.h, items: nav, active <=> active, compact_nav: .BottomBar, variant: .Inset) {
        text(f"Destination #{active ?? 1u64}")
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app
import { light } from "@fret_ui/app/themes"

// Scope @theme or override exported shell parts cleanly without remounting:
frame(w: $view.w, h: $view.h) @theme(apply: light) {
    app::AppShell(items: nav, active <=> active, compact_nav: .BottomBar, variant: .Inset) {
        override part root {
            bg: $app::AppTokens.surface.base
        }
        text("Adaptive content")
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

// AppHost feeds live physical window dimensions into $view.w / $view.h so
// AppShell switches breakpoints at 60 FPS during window resize:
let host = AppHost::with_mount(HostConfig::new("Shell", 1280, 800), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("shell.fret"), "Shell")
})?;`,
  },
  {
    id: 'collections',
    kit: 'app',
    shortTitle: 'Data Collections',
    title: 'DataTable, VirtualList, TreeView & Pagination',
    summary: 'Sortable data tables, O(visible) virtualized lists for 100k+ rows, hierarchical tree explorers with guides, and pagination controls.',
    components: ['DataTable', 'VirtualList', 'TreeView', 'Pagination'],
    aliases: ['table', 'grid', 'list', 'tree', 'virtual', 'rows', 'explorer'],
    keyboard: [
      ['Up / Down', 'Move active row in DataTable, VirtualList, or TreeView'],
      ['Left / Right', 'Collapse or expand branch nodes in TreeView'],
      ['Enter / Space', 'Select active row or trigger sort column'],
    ],
    a11y: [
      'VirtualList and virtualized DataTable recycle fixed node pools with 0 steady-state allocations.',
      'TreeView projects ARIA tree/treeitem depth, setsize, and expanded states to AccessKit.',
      'Pagination disables boundary prev/next buttons cleanly and announces page status.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

export component FilesExplorer(
    columns: List<app::DataTableColumn>,
    rows: List<app::DataTableRow>,
) {
    state selected: RowKey? = 1u64
    state page: Int = 1
    col(gap: $app::AppTokens.space.md) {
        app::DataTable(columns: columns, rows: rows, selected: selected, sortable: true) {
            on select(row) => set selected = row
        }
        app::Pagination(page <=> page, page_count: 5, show_status: true)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::TreeView(items: tree_items, selected <=> active_node, show_guides: true) {
    override part root {
        bg: $app::AppTokens.surface.raised
    }
}`,
    host: `use fret_data::patch::{VirtualAdapters, VirtualWindowSnapshot};

// For 10k-1M+ rows, stage only the visible window + overscan via VirtualAdapters:
// mount.stage_virtual_adapter("rows", snapshot)?;`,
  },
  {
    id: 'feedback',
    kit: 'app',
    shortTitle: 'Feedback & Surfaces',
    title: 'Card, Badge, Chip, Alert, Callout, Toast, Progress, Skeleton & EmptyState',
    summary: 'Structured surface cards, semantic status badges, filter chips, inline alerts, dismissible toasts, progress bars, skeletons, and empty states.',
    components: ['Card', 'Badge', 'Chip', 'Alert', 'Callout', 'Toast', 'Progress', 'Skeleton', 'EmptyState', 'StatusIndicator'],
    aliases: ['notice', 'banner', 'loading', 'spinner', 'tag', 'pill', 'status'],
    keyboard: [
      ['Tab / Enter / Space', 'Toggle interactive Filter Chips or dismiss Toasts/Callouts'],
      ['Escape', 'Dismiss active transient Toast'],
    ],
    a11y: [
      'Alert and Toast expose ARIA status/alert live regions for polite or assertive announcements.',
      'Progress projects determinate min/max/value or indeterminate busy labels.',
      'Skeleton animations honor prefers-reduced-motion automatically.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

export component BuildStatus() {
    state filter_ok: Bool = true
    col(gap: $app::AppTokens.space.md) {
        row(gap: $app::AppTokens.space.sm) {
            app::Badge(label: "Passed", tone: .Success, dot: true)
            app::Chip(label: "GPU Only", kind: .Filter, selected <=> filter_ok)
        }
        app::Progress(value: 78.0, label: "Compiling shaders")
        app::Alert(title: "All gates green", description: "0 steady allocations.", tone: .Success)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::Card(title: "Metrics", variant: .Outlined) {
    override part root {
        radius: $app::AppTokens.radius.lg
    }
}`,
    host: `use fret_data::UiValue;

// Update progress smoothly without re-mounting the card tree:
let progress = store.path("build.progress");
store.set(progress, UiValue::Number(78.0));`,
  },
  {
    id: 'command',
    kit: 'app',
    shortTitle: 'Command & Dev Chrome',
    title: 'CommandPalette, CodeBlock, Kbd, Avatar, Breadcrumb & PageHeader',
    summary: 'Keyboard-first command palettes, copyable code blocks, platform-aware keycaps, user avatars, interactive breadcrumbs, and page headers.',
    components: ['CommandPalette', 'CodeBlock', 'Kbd', 'Avatar', 'Breadcrumb', 'PageHeader'],
    aliases: ['cmdk', 'palette', 'shortcut', 'code', 'header', 'avatar', 'crumb'],
    keyboard: [
      ['⌘K / Ctrl+K', 'Conventional app shortcut to open CommandPalette'],
      ['Up / Down + Enter', 'Navigate and execute filtered palette commands'],
      ['Escape', 'Close CommandPalette and restore prior focus'],
    ],
    a11y: [
      'CommandPalette implements combobox + listbox semantics with instant query filtering.',
      'Breadcrumb renders an ARIA navigation landmark with aria-current on the final item.',
      'Kbd formats chord hints cleanly for screen readers via accessible_label.',
    ],
    usage: `@fret(1)
import "@fret_ui/app" as app

export component DevHeader(commands: List<app::CommandOptionData>) {
    state open: Bool = false
    state query: String = ""
    app::PageHeader(title: "Design System", description: "Typed tokens and controls") {
        fill leading { app::Avatar(label: "Maya Chen", initials: "MC") }
        fill actions {
            app::CommandPalette(open <=> open, query <=> query, items: commands) {
                fill trigger {
                    app::Button(label: "Search", variant: .Outline) {
                        fill suffix { app::Kbd(chord: "Ctrl+K") }
                        on activate => set open = true
                    }
                }
            }
        }
    }
}`,
    skin: `@fret(1)
import "@fret_ui/app" as app

app::CodeBlock(
    title: "main.fret",
    code: "@fret(1)\napp::Button(label: \"Deploy\")",
    lines: [
        { id: 1u64, text: "@fret(1)" },
        { id: 2u64, text: "app::Button(label: \"Deploy\")", highlighted: true },
    ],
    show_line_numbers: true,
) {
    override part root {
        radius: $app::AppTokens.radius.md
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

let host = AppHost::with_mount(HostConfig::new("Dev Console", 1024, 680), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("header.fret"), "DevHeader")
})?
.on_action(|_ctx, published| {
    if published.action.name == "cmd.execute" {
        println!("Executed command: {:?}", published.action.payload);
    }
});`,
  },

  // =========================================================================
  // STUDIO KIT (6 pages)
  // =========================================================================
  {
    id: 'studio-numeric',
    kit: 'studio',
    shortTitle: 'Scrub & Vec Rows',
    title: 'ScrubNumber, Vec2/3/4Row & PropertyRow',
    summary: 'DCC-grade drag-to-scrub numeric inputs, proportional X/Y/Z/W vector rows with axis color coding, and keyframeable inspector property rows.',
    components: ['ScrubNumber', 'Vec2Row', 'Vec3Row', 'Vec4Row', 'PropertyRow', 'PropertyGroup'],
    aliases: ['transform', 'inspector', 'vector', 'number', 'drag', 'keyframe', 'dcc'],
    keyboard: [
      ['Drag Left / Right', 'Scrub value continuously (hold Shift for fine step, Ctrl for snap)'],
      ['Click / Enter', 'Switch from scrub pill into direct numeric text entry'],
      ['Escape', 'Cancel edit and restore pre-drag value'],
    ],
    a11y: [
      'ScrubNumber exposes spinbutton semantics alongside pointer-lock-friendly drag deltas.',
      'Vec3Row supports proportional axis locking and keyframe state indicators (.Animated / .Driven).',
      'PropertyGroup enforces aligned inspector label columns across sibling rows.',
    ],
    usage: `@fret(1)
import "@fret_ui/studio" as studio

export component TransformInspector() {
    state pos: studio::Vec3 = { x: 0.0, y: 1.5, z: -3.0 }
    state linked: Bool = true
    state scale: studio::Vec3 = { x: 1.0, y: 1.0, z: 1.0 }
    studio::PropertyGroup(label: "Transform") {
        studio::Vec3Row(label: "Position", value <=> pos, step: 0.1, can_keyframe: true)
        studio::Vec3Row(label: "Scale", value <=> scale, proportional <=> linked, show_link: true)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/studio" as studio

studio::ScrubNumber(value <=> exposure, unit: " EV", step: 0.05) {
    override part input {
        radius: $studio::StudioTokens.radius.sm
    }
}`,
    host: `use fret::prelude::*;

// Apply continuous scrub updates directly to your 3D scene entity transform
// while committing a single undo record on pointer release.`,
  },
  {
    id: 'studio-dock',
    kit: 'studio',
    shortTitle: 'Dock & Split Chrome',
    title: 'DockTabBar, SplitPanel, ToolStrip, StatusBar & WorkbenchTitlebar',
    summary: 'Full desktop IDE/DCC workbench chrome: draggable split panes, dockable tab strips, exclusive viewport toolbars, breadcrumbs, and telemetry status bars.',
    components: ['DockTabBar', 'SplitPanel', 'ToolStrip', 'StatusBar', 'WorkbenchTitlebar'],
    aliases: ['workbench', 'ide', 'split', 'resize', 'toolbar', 'titlebar', 'pane'],
    keyboard: [
      ['Left / Right / Up / Down', 'Resize focused SplitPanel handle in accessible increments'],
      ['Double-Click Handle', 'Reset SplitPanel ratio to reset_ratio (0.5)'],
      ['Q / W / E / R', 'Conventional viewport tool shortcuts in ToolStrip'],
    ],
    a11y: [
      'SplitPanel renders a focusable ARIA separator with min/max ratio clamping.',
      'DockTabBar supports dirty-dot indicators, pinned tabs, and focused-group styling.',
      'WorkbenchTitlebar handles macOS traffic-light safe areas and RTL mirroring automatically.',
    ],
    usage: `@fret(1)
import "@fret_ui/studio" as studio

export component WorkbenchFrame(tabs: List<studio::DockTab>) {
    state active: RowKey? = 1u64
    state ratio: Number = 0.65
    col(w: $view.w, h: $view.h) {
        studio::WorkbenchTitlebar(title: "Fret Studio", controls: false)
        studio::SplitPanel(w: 100%, h: 1fr, value <=> ratio) {
            fill first { studio::DockTabBar(tabs: tabs, active <=> active) }
            fill second { text("Inspector") }
        }
        studio::StatusBar(label: "Ready", fps: 60.0, tone: .Success)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/studio" as studio

studio::StatusBar(label: "Synced", fps: 60.0) {
    override part status {
        bg: $studio::StudioTokens.surface.panel
    }
}`,
    host: `use fret_dockspace::DockHost;

// Pair DockTabBar & SplitPanel with kits/fret-dockspace for full multi-window
// tear-off docking and serialized workspace layout snapshots.`,
  },
  {
    id: 'studio-outliner',
    kit: 'studio',
    shortTitle: 'Outliner & Layers',
    title: 'TreeOutliner, LayerStack, InspectorSection & ReorderableList',
    summary: 'Scene hierarchy outliners with inline rename/visibility toggles, blend-mode layer stacks, collapsible inspector sections, and reorderable lists.',
    components: ['TreeOutliner', 'LayerStack', 'InspectorSection', 'ReorderableList'],
    aliases: ['scene', 'hierarchy', 'layers', 'blend', 'tree', 'inspector'],
    keyboard: [
      ['Up / Down', 'Navigate scene nodes or layers; Shift extends multi-selection'],
      ['Left / Right', 'Collapse or expand hierarchy branches'],
      ['F2 / Enter', 'Begin inline rename on focused outliner row'],
      ['Delete', 'Emit delete(keys) for selected scene objects'],
    ],
    a11y: [
      'TreeOutliner supports multi-select, drag-drop zone indicators, and empty-state slots.',
      'LayerStack pairs blend mode selection, opacity scrubbing, and lock/visibility toggles.',
      'InspectorSection wraps headless::Collapsible with animated reveal and reset affordances.',
    ],
    usage: `@fret(1)
import "@fret_ui/studio" as studio

export component SceneSidebar(nodes: List<studio::OutlinerItem>, layers: List<studio::LayerItem>) {
    state sel: List<RowKey> = [1u64]
    state open: Bool = true
    col(gap: $studio::StudioTokens.space.sm) {
        studio::InspectorSection(label: "Hierarchy", expanded <=> open) {
            studio::TreeOutliner(mode: .Inline, items: nodes, selection <=> sel, view_height: 180dp)
        }
        studio::LayerStack(layers: layers)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/studio" as studio

studio::InspectorSection(label: "Lighting", expanded <=> open) {
    override part trigger {
        bg: $studio::StudioTokens.surface.panel
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

let host = AppHost::with_mount(HostConfig::new("Outliner", 960, 640), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("sidebar.fret"), "SceneSidebar")
})?
.on_action(|_ctx, published| {
    if published.action.name == "outliner.select" {
        // Sync scene graph selection and refresh PropertyInspector bindings
    }
});`,
  },
  {
    id: 'studio-color',
    kit: 'studio',
    shortTitle: 'Color, Gradient & Curves',
    title: 'ColorPickerPopover, WorkbenchColorPicker, GradientEditor & CurveRampPreview',
    summary: 'HDR-aware color fields, swatch palettes, multi-stop OKLab/LinearRGB gradient ramp editors, and easing curve previews.',
    components: ['ColorPickerPopover', 'WorkbenchColorPicker', 'ColorField', 'GradientEditor', 'CurveRampPreview'],
    aliases: ['swatch', 'ramp', 'oklab', 'hdr', 'bezier', 'easing', 'palette'],
    keyboard: [
      ['Tab / Enter', 'Open ColorPickerPopover or select gradient stops'],
      ['Left / Right', 'Nudge selected gradient stop position'],
      ['Escape', 'Dismiss color popover cleanly'],
    ],
    a11y: [
      'GradientEditor supports LinearRGB, sRGB, and OKLab perceptual interpolation modes.',
      'ColorField displays HDR exposure tags alongside swatch previews and hex readouts.',
      'CurveRampPreview exposes preset selectors with accessible curve descriptions.',
    ],
    usage: `@fret(1)
import "@fret_ui/studio" as studio

export component MaterialRamp(stops: List<studio::GradientStop>) {
    state interp: studio::GradientInterpolation = .Oklab
    state preset: studio::CurvePreset = .EaseInOut
    col(gap: $studio::StudioTokens.space.md) {
        studio::GradientEditor(stops: stops, interpolation <=> interp)
        studio::CurveRampPreview(label: "Falloff", preset <=> preset)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/studio" as studio

studio::GradientEditor(stops: stops, interpolation <=> interp) {
    override part editor {
        bg: $studio::StudioTokens.surface.panel
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

// Bake GradientEditor stops into a 1D LUT texture or shader uniform buffer in on_action.`,
  },
  {
    id: 'studio-canvas',
    kit: 'studio',
    shortTitle: 'NodeGraph & Timelines',
    title: 'NodeGraph, DopesheetEditor & TimelineEditor',
    summary: 'High-density canvas editors for shader/logic node graphs, animation dopesheets, and keyframe timelines with transport and snap controls.',
    components: ['NodeGraph', 'DopesheetEditor', 'TimelineEditor'],
    aliases: ['graph', 'noodles', 'shader', 'animation', 'keyframes', 'sequencer'],
    keyboard: [
      ['Space', 'Toggle Play / Pause transport in DopesheetEditor'],
      ['F', 'Frame all or frame selected nodes/keyframes'],
      ['Ctrl/⌘ + Z / Shift+Z', 'Undo and Redo canvas mutations'],
    ],
    a11y: [
      'Canvas host slots accept GPU/CPU custom vector layers (kits/fret-graph & kits/fret-dopesheet).',
      'Track headers expose mute, lock, collapse, and visibility controls with keyboard traversal.',
      'Zoom and playhead readouts render in tabular monospace to avoid layout jitter.',
    ],
    usage: `@fret(1)
import "@fret_ui/studio" as studio

export component AnimationDeck(tracks: List<studio::DopesheetTrackRow>) {
    state playing: Bool = false
    studio::DopesheetEditor(
        h: 260dp,
        fps: 60.0,
        playing: playing,
        tracks: tracks,
    ) {
        on play_pause => set playing = !playing
        fill canvas {
            // Mount fret-dopesheet retained canvas renderer here
            frame(w: 100%, h: 100%, bg: $studio::StudioTokens.surface.input)
        }
    }
}`,
    skin: `@fret(1)
import "@fret_ui/studio" as studio

studio::NodeGraph(title: "Material Graph", show_minimap_toggle: true) {
    override part toolbar {
        bg: $studio::StudioTokens.surface.panel
    }
}`,
    host: `use fret_graph::GraphController;
use fret_dopesheet::DopesheetController;

// Pair NodeGraph with kits/fret-graph and DopesheetEditor with kits/fret-dopesheet
// for O(visible) culling, bezier noodles, and box selection.`,
  },
  {
    id: 'studio-diagnostics',
    kit: 'studio',
    shortTitle: 'Console, Assets & Profiler',
    title: 'LogConsole, AssetGrid, AssetReferenceField, ProfilerCharts & DiffStat',
    summary: 'Diagnostic tool panels for structured log filtering, project asset browsers, asset drop slots, frame-budget bar charts, flame graphs, and diff stats.',
    components: ['LogConsole', 'AssetGrid', 'AssetReferenceField', 'FrameHistoryBarChart', 'ProfilerFlameGraph', 'DiffStat'],
    aliases: ['logs', 'console', 'profiler', 'flamegraph', 'assets', 'diff', 'telemetry'],
    keyboard: [
      ['Arrows', 'Navigate AssetGrid tiles and LogConsole entries'],
      ['Enter', 'Open asset picker or inspect selected log detail'],
      ['Delete / Backspace', 'Clear assigned reference in AssetReferenceField'],
    ],
    a11y: [
      'LogConsole separates Info, Warning, Error, and Success filter toggles with search.',
      'AssetReferenceField communicates Assigned, Missing, Incompatible, and Pending states without relying on color alone.',
      'FrameHistoryBarChart and ProfilerFlameGraph keep 16.6ms / 8.3ms budget lines legible in all themes.',
    ],
    usage: `@fret(1)
import "@fret_ui/studio" as studio

export component DiagnosticsDock(
    assets: List<studio::AssetItem>,
    frame_history: studio::FrameHistoryView,
    log_entries: List<studio::LogEntry>,
) {
    state selected: RowKey? = 1u64
    col(gap: $studio::StudioTokens.space.md) {
        studio::AssetGrid(assets: assets, selection <=> selected, view_height: 120dp)
        studio::FrameHistoryBarChart(view: frame_history, label: "Frame Budget", plot_height: 96dp)
        studio::LogConsole(rows: log_entries, view_height: 160dp)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/studio" as studio

studio::FrameHistoryBarChart(view: frame_history, label: "GPU Frame Time", plot_height: 96dp) {
    override part chart {
        bg: $studio::StudioTokens.surface.viewport
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

// Feed rolling frame timings from SurfaceFrameResult directly into FrameHistoryView.`,
  },

  // =========================================================================
  // GAME & HUD KIT (7 pages — Kenney CC0 2x Adventure Nine-Slice + Tiny Dungeon)
  // =========================================================================
  {
    id: 'game-rpg-systems',
    kit: 'game',
    shortTitle: 'RPG Systems & CJK/RTL',
    title: 'GlossaryTooltip, VerticalNameplate, RichText Dialogue, SlotTransfer & Slanted Vitals',
    summary: 'Nested hover-lock glossary cards, vertical Neo-Chinese nameplates (writing_mode: .vertical_rl), styled rich-text dialogue reveals, drag-overlay slot transfers, slanted kinetic combat bars, and RTL directional mirroring.',
    components: ['GlossaryTooltip', 'GlossaryCard', 'VerticalNameplate', 'DialogueBox', 'InventoryGridTransfer', 'CombatVitalsTrack'],
    aliases: ['glossary', 'nested', 'hover-lock', 'vertical', 'cjk', 'rtl', 'bidi', 'richtext', 'transfer', 'slant'],
    keyboard: [
      ['Tab / Shift+Tab', 'Move focus across glossary triggers, dialogue choices, slots, and RTL controls'],
      ['Enter / Space', 'Open glossary cards, choose dialogue branches, or trigger quick/split slot transfers'],
      ['Escape', 'Dismiss topmost nested GlossaryTooltip card'],
    ],
    a11y: [
      'GlossaryTooltip exposes live lock progress and stack depth with keyboard-accessible focus and Escape dismissal.',
      'VerticalNameplate preserves heading semantics while laying out upright and mixed CJK text in vertical-rl mode.',
      'RTL containers mirror directional glyphs (mirror_rtl: true) and slanted combat tracks automatically.',
    ],
    usage: `@fret(1)
import "@fret_ui/game" as game

export component SystemsStrip() {
    row(gap: 16dp, align_y: .start) {
        game::VerticalNameplate(
            title: "青龙偃月",
            subtitle: "武圣 · 关羽",
            seal: "印",
            orientation: .Upright,
            crisp: true,
        )
        game::GlossaryTooltip(
            title: "破甲 · Sunder",
            category: "STATUS",
            lock_delay: 600ms,
            summary: "Reduces armor by 30% for 6 s.",
        ) {
            game::GlossaryTooltip(
                title: "脆弱 · Vulnerable",
                category: "NESTED",
                lock_delay: 600ms,
                summary: "+25% incoming damage while active.",
            )
        }
    }
}`,
    skin: `@fret(1)
import "@fret_ui/game" as game

game::VerticalNameplate(title: "青龙偃月", subtitle: "武圣 · 关羽", seal: "印") {
    override part root {
        border_top_color: $game::GameTokens.accent
    }
    override part title {
        letter_spacing: 0.08rem
    }
}`,
    host: `use fret_data::UiValue;
use fret_host::{AppHost, HostConfig, LiveMount};

// Bind rich-text dialogue, glossary lock states, and SlotTransfer quick/split intents
// directly over DataStore without cloning retained subtrees:
let host = AppHost::with_mount(HostConfig::new("RPG Systems", 1280, 860), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("game_rpg_systems.fret"), "Demo")
})?;`,
  },
  {
    id: 'game-rpg-ui',
    kit: 'game',
    shortTitle: 'Nine-Slice RPG UI',
    title: 'Production Fantasy RPG HUD (Kenney 2× Nine-Slice + Live Skin Swap)',
    summary: 'Commercial-grade interactive fantasy RPG interface built with Fret native nine_slice textures, glossy segmented vitals, carved-wood skill docks, parchment relic lore cards, and live flat-HUD skin swapping over shared state.',
    components: ['nine_slice', 'BossHealthBar', 'VitalBar', 'SkillBar', 'InventoryGrid'],
    aliases: ['rpg', 'nineslice', 'nine-slice', 'fantasy', 'kenney', 'skin', 'parchment', 'game-ui'],
    keyboard: [
      ['Tab / Shift+Tab', 'Move focus across skill slots, combat buttons, and relic cards'],
      ['Enter / Space', 'Cast skills, drink potions, inspect relics, or swap skins live'],
    ],
    a11y: [
      'Nine-slice texture chrome is marked decorative (hit: .none, a11y: .decorative) while semantic Button and ProgressBar roles stay intact.',
      'Live skin switcher swaps between Kenney 2× nine-slice art and @fret_ui/game tactical HUD with zero combat-state loss.',
      'Dark mahogany ink (#2D1C10) on warm parchment (#FFF2D6) preserves crisp readability across every card and badge.',
    ],
    usage: `@fret(1)
// Crisp 2x Retina nine-slice RPG panel using inset_scale: 2.0
stack(w: 100%, h: .fit) {
    nine_slice(
        texture: "@fret_ui/stories/assets/kenney/ui/panel_brown_corners_a.png",
        w: 100%,
        h: 100%,
        nine_slice: { top: 34px, bottom: 34px, start: 34px, end: 34px },
        inset_scale: 2.0,
        hit: .none,
        a11y: .decorative,
    )
    col(w: 100%, pad: 18dp, gap: 10dp) {
        text("SUNFIRE GREATSWORD", color: #4A2A14, font_weight: 800)
        text("+84 Solar ATK · +16% Crit", color: #7C2B1D, font_weight: 700)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/game" as game

// Skin standard @fret_ui/game widgets with custom nine-slice overlays or part overrides:
game::BossHealthBar(
    title: "Aurelia, Cinder Sovereign",
    current: boss_hp,
    phase_notches: [{ id: 1u64, position: 0.5 }],
) {
    override part root { bg: .transparent; border_width: 0px }
    override part title { color: #FFF8E6; letter_spacing: 0.06rem }
    override part notch { bg: #2A140CC8 }
}`,
    host: `use fret_data::UiValue;
use fret_host::{AppHost, HostConfig, LiveMount};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = HostConfig::new("Fantasy RPG HUD", 1280, 720);
    AppHost::with_mount(config, |(tree, store, controls)| {
        let boss_hp = store.path("combat.boss_hp");
        store.set(boss_hp, UiValue::Number(0.72));
        LiveMount::from_source(tree, store, controls, include_str!("game_rpg_ui.fret"), "Demo")
    })?
    .on_action(|ctx, published| {
        if published.action.name == "combat.strike_boss" {
            let hp = ctx.ui.store.path("combat.boss_hp");
            let next = match ctx.ui.store.get(hp) {
                Some(UiValue::Number(v)) => (v - 0.14).max(0.0),
                _ => 0.58,
            };
            ctx.ui.store.set(hp, UiValue::Number(next));
        }
    })
    .run(())?;
    Ok(())
}`,
  },
  {
    id: 'game-boss-vitals',
    kit: 'game',
    shortTitle: 'Boss & Combat Vitals',
    title: 'BossHealthBar, VitalBar, ActionPromptChip & ObjectiveBanner',
    summary: 'Multi-phase boss health bars with ghost damage trails and poise stagger meters, player health/mana/shield vitals, objective banners, and action prompts.',
    components: ['BossHealthBar', 'VitalBar', 'ActionPromptChip', 'ObjectiveBanner'],
    aliases: ['hp', 'health', 'mana', 'shield', 'boss', 'stagger', 'hud', 'rpg'],
    keyboard: [
      ['Tab / Gamepad D-Pad', 'Navigate interactive HUD buttons cleanly'],
      ['Enter / Gamepad A', 'Trigger combat actions and inspect live ghost trails'],
    ],
    a11y: [
      'Ghost-damage catchup trails and hit-flash animations disable gracefully under prefers-reduced-motion.',
      'Switch to Light or Pine above to preview the built-in Parchment RPG theme, or HC for WCAG AAA HUD outlines.',
      'ActionPromptChip adapts glyphs between Keyboard and Gamepad devices.',
    ],
    usage: `@fret(1)
import "@fret_ui/game" as game

export component BossEncounterHud(hp: Number, ghost: Number, stagger: Number) {
    col(gap: 12dp) {
        game::BossHealthBar(
            title: "Aurelia, Cinder Sovereign",
            current: hp,
            ghost: ghost,
            stagger: stagger,
            phase_notches: [{ id: 1u64, position: 0.33 }, { id: 2u64, position: 0.66 }],
        )
        game::VitalBar(label: "Health", kind: .Health, current: 0.82, shield: 0.35, readout: "197 / 240")
    }
}`,
    skin: `@fret(1)
import "@fret_ui/game" as game

// Apply built-in Parchment RPG or High-Contrast HUD themes on any container:
col @theme(apply: game::hud_parchment_rpg) {
    game::BossHealthBar(title: "Cinder Sovereign", current: 0.62)
}`,
    host: `use fret_data::UiValue;

// Push combat telemetry from your ECS / gameplay loop at 0 B steady-state alloc:
let boss_hp = store.path("boss.hp");
let boss_stagger = store.path("boss.stagger");
store.set(boss_hp, UiValue::Number(0.74));
store.set(boss_stagger, UiValue::Number(0.58));`,
  },
  {
    id: 'game-skill-bar',
    kit: 'game',
    shortTitle: 'SkillBar, CastBar & Auras',
    title: 'SkillBar, CastBar & AuraStrip',
    summary: 'RPG/ARPG action hotbars with sprite icons, radial/sweep cooldown overlays, charge pips, spell cast bars with channel ticks, and buff/debuff aura strips.',
    components: ['SkillBar', 'CastBar', 'AuraStrip'],
    aliases: ['hotbar', 'abilities', 'spells', 'cooldown', 'buff', 'debuff', 'cast'],
    keyboard: [
      ['1 – 5 / Q / E', 'Conventional hotbar bindings displayed on slot keycaps'],
      ['Left / Right + Enter', 'Traverse and cast abilities via keyboard or gamepad focus'],
    ],
    a11y: [
      'SkillBar distinguishes cooldown, resource shortage, disabled, and queued states with distinct shapes and labels.',
      'AuraStrip communicates buff vs debuff polarity and expiring timers without relying on hue alone.',
      'Sprite assets load via typed AssetRef<Image> handles with zero raw URL plumbing.',
    ],
    usage: `@fret(1)
import "@fret_ui/game" as game

export component ActionHud(slots: List<game::SkillSlotItem>) {
    state active: RowKey? = 1u64
    col(gap: 12dp) {
        game::CastBar(spell: "Arcane Tempest", progress: 0.64, remaining_seconds: 0.9)
        game::SkillBar(slots: slots, current: active) {
            on activate(id) => set active = id
        }
    }
}`,
    skin: `@fret(1)
import "@fret_ui/game" as game

game::SkillBar(slots: slots, current: active) {
    override part root {
        bg: $game::GameTokens.panel_translucent
        radius: $game::GameTokens.radius
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

let host = AppHost::with_mount(HostConfig::new("Action HUD", 1280, 720), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("action_hud.fret"), "ActionHud")
})?
.on_action(|_ctx, published| {
    if published.action.name == "combat.cast_skill" {
        // Trigger ability activation and start cooldown timer in gameplay state
    }
});`,
  },
  {
    id: 'game-inventory',
    kit: 'game',
    shortTitle: 'Inventory & Loot',
    title: 'InventoryGrid, InventorySlotCard, ItemCompareOverlay & LootBanner',
    summary: 'Rarity-coded RPG inventory cards and grids, side-by-side gear stat comparison overlays, and animated legendary loot pickup banners.',
    components: ['InventoryGrid', 'InventorySlotCard', 'ItemCompareOverlay', 'LootBanner', 'StatDiffCard'],
    aliases: ['bag', 'loot', 'gear', 'equipment', 'rarity', 'compare', 'stats'],
    keyboard: [
      ['Arrows / D-Pad', 'Navigate inventory slots'],
      ['Enter / Space', 'Select slot to inspect and compare against equipped gear'],
    ],
    a11y: [
      'Rarity tiers (Common through Legendary) pair semantic color tokens with explicit text badges.',
      'ItemCompareOverlay highlights upgrades/downgrades with directional deltas, respecting lower_is_better metrics.',
      'LootBanner announces item drops politely without stealing combat focus.',
    ],
    usage: `@fret(1)
import "@fret_ui/game" as game

export component LootShowcase(
    equipped: game::CompareItemSummary,
    candidate: game::CompareItemSummary,
    stats: List<game::StatDiff>,
) {
    col(gap: 14dp) {
        game::LootBanner(title: "Sunforged Greatsword", rarity: .Legendary, power: 486)
        game::ItemCompareOverlay(equipped: equipped, candidate: candidate, stats: stats)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/game" as game

game::InventorySlotCard(label: "Sunforged Sword", rarity: .Legendary, show_rarity: true) {
    override part root {
        border: { width: 2px, color: $game::GameTokens.rarity.legendary }
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

// Publish equipped + hovered candidate summaries from your RPG inventory system via DataStore.`,
  },
  {
    id: 'game-dialogue',
    kit: 'game',
    shortTitle: 'Dialogue, Quests & Compass',
    title: 'DialogueBox, QuestTracker & CompassBar',
    summary: 'Portrait dialogue plates with typewriter text reveal and branching choices, collapsible quest objective trackers, and directional compass bars.',
    components: ['DialogueBox', 'QuestTracker', 'CompassBar', 'SubtitleOverlay'],
    aliases: ['npc', 'rpg', 'typewriter', 'quest', 'compass', 'narrative', 'choices'],
    keyboard: [
      ['1 / 2 / 3', 'Pick numbered dialogue choices directly'],
      ['Enter / Space', 'Skip typewriter reveal or advance dialogue'],
      ['Up / Down', 'Move between dialogue choice buttons or quest items'],
    ],
    a11y: [
      'DialogueBox supports instant-reveal accessibility mode and punctuation-aware pacing.',
      'CompassBar projects elevation indicators (Above / Level / Below) and faction markers.',
      'QuestTracker pairs numeric progress counts with progress bars for scannability.',
    ],
    usage: `@fret(1)
import "@fret_ui/game" as game

export component NpcConversation(choices: List<game::DialogChoice>) {
    game::DialogueBox(
        speaker: "Archmage Lyra",
        speaker_title: "Keeper of the Spire",
        portrait: "@fret_ui/stories/assets/kenney/hero_mage.png",
        line: "The spire's outer wards falter at dusk. Choose our approach.",
        choices: choices,
    ) {
        on choose(id) => emit pick_dialogue_branch(id)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/game" as game

game::DialogueBox(speaker: "Archmage Lyra", line: "Choose wisely.") {
    override part root {
        bg: $game::GameTokens.panel
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

let host = AppHost::with_mount(HostConfig::new("Dialogue", 1280, 720), |(tree, store, controls)| {
    LiveMount::from_source(tree, store, controls, include_str!("dialogue.fret"), "NpcConversation")
})?
.on_action(|_ctx, published| {
    if published.action.name == "dialogue.choose" {
        // Advance narrative state machine and publish next speaker/line/choices
    }
});`,
  },
  {
    id: 'game-tactical',
    kit: 'game',
    shortTitle: 'Tactical HUD & Radial',
    title: 'RadialWheel, PartyFrame, KillFeed, PromptLegend & Scoreboard',
    summary: '6-slice tactical radial ping wheels, squad party health frames, live combat kill feeds, input prompt legends, and faction scoreboards.',
    components: ['RadialWheel', 'PartyFrame', 'KillFeed', 'PromptLegend', 'Scoreboard'],
    aliases: ['wheel', 'ping', 'squad', 'party', 'scoreboard', 'killfeed', 'multiplayer'],
    keyboard: [
      ['Pointer / Analog Stick', 'Aim outside deadzone to highlight a RadialWheel slice'],
      ['Arrows + Enter', 'Traverse and confirm radial options via keyboard'],
      ['Escape', 'Cancel radial selection without activating'],
    ],
    a11y: [
      'RadialWheel supports deadzone hysteresis, disabled-reason tooltips, and full keyboard fallback.',
      'PartyFrame communicates leader, downed, shield, and targeted states with clear iconography.',
      'Scoreboard highlights the local player row and uses tabular numerals for K/D/A and ping.',
    ],
    usage: `@fret(1)
import "@fret_ui/game" as game

export component SquadHud(
    items: List<game::RadialItem>,
    members: List<game::PartyMember>,
) {
    state ping: String? = "ward"
    row(gap: 16dp, align_y: .start) {
        game::RadialWheel(items: items, value: ping) {
            on select(v) => set ping = v
        }
        game::PartyFrame(members: members)
    }
}`,
    skin: `@fret(1)
import "@fret_ui/game" as game

game::Scoreboard(teams: teams, local_player: 1u64) {
    override part root {
        bg: $game::GameTokens.panel_translucent
    }
}`,
    host: `use fret_host::{AppHost, HostConfig, LiveMount};

// Route gamepad seat navigation into RadialWheel via InputEvent::Navigate
// and push squad health updates straight into DataStore via store.set(path, ...).`,
  },
];
