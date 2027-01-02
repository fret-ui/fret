#[cfg(test)]
#[path = "../support/ux_smoke.rs"]
mod ux_smoke;

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use fret_base::{
    BaseRuntime, CONTROL_TAGS, Toast, ToastTimer, TreeViewSkin, UiSurfaceRuntime, WriteOutcome,
    WriteRejection,
};
use fret_core::{
    ActionId, ChangeSource, CommandAvailability, CommandContext, CommandDescriptor, EditPhase,
    InputEvent, InputResponse, NodeId, PointerButton, PointerId, UiAction, UiTree, UiValue,
    behaviors::KeepLifecycle,
    input::PointerPhase,
    semantics::SemanticsRole,
    text::{Blob, GenericFamily, TextLayoutCache},
};
use fret_data::{
    BlueprintError, ColorScheme, DataStore, SurfaceEnvironment, UiBlueprint,
    frame::SurfaceFrameInput,
    patch::{CustomTagSpec, EnvironmentScope, MountOptions},
    runtime::MountedBundle,
};
use fret_grid::DATA_GRID_TAG;
#[cfg(test)]
use fret_host::session::HostSession;
use fret_host::{
    AppHost, HostWindowId, SurfaceId,
    session::{
        ClipboardService, FrameRequests, HostApp, HostCommand, HostConfig, HostEnvironment,
        HostedSurface, RedrawPolicy,
    },
};
#[cfg(test)]
use fret_render::Color;
use fret_render::UiSurface;
use fret_table::DATA_TABLE_TAG;
use winit::window::Theme;

mod assets;
mod capture;
mod code_highlight;
mod code_inspector;
#[cfg(test)]
use fret_host::text_surface::{ClipboardPort, ClipboardRead};
#[cfg(test)]
#[derive(Debug, Default)]
struct MockClipboard {
    text: String,
    fail_read: bool,
    fail_write: bool,
}

#[cfg(test)]
impl ClipboardPort for MockClipboard {
    fn read_text(&mut self, max_bytes: usize) -> ClipboardRead {
        if self.fail_read {
            return ClipboardRead::Error;
        }
        if self.text.len() > max_bytes {
            return ClipboardRead::OverLimit {
                actual_bytes: self.text.len(),
                max_bytes,
            };
        }
        ClipboardRead::Ok(self.text.clone())
    }

    fn set_text(&mut self, text: &str) -> bool {
        if self.fail_write {
            return false;
        }
        self.text.clear();
        self.text.push_str(text);
        true
    }
}

mod collections;
mod color;
mod datetime;
#[path = "../support/package.rs"]
mod package;
mod settings;
mod stories;
mod verification;
#[cfg(feature = "hot-reload")]
mod watch;

use collections::GalleryCollections;
use settings::SettingsForm;
use stories::{StoryCatalog, StoryFixture, StoryHost, StoryMotion};
use verification::{gallery_key, select_page, verify_settings, verify_staples};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type GallerySurface = (SurfaceId, Box<HostedSurface>);
type GallerySurfaces = [GallerySurface; 3];

const CATALOG_SURFACE: SurfaceId = SurfaceId::ROOT;
const APP_SURFACE: SurfaceId = SurfaceId(2);
const STUDIO_SURFACE: SurfaceId = SurfaceId(3);
const DUAL_SURFACE: SurfaceId = SurfaceId(4);

fn story_surface_id(index: usize) -> Option<SurfaceId> {
    (DUAL_SURFACE.0 + 1)
        .checked_add(u64::try_from(index).ok()?)
        .map(SurfaceId)
}
const WINDOW_SIZE: [u32; 2] = [1220, 860];
const HEADLESS_TARGET: fret_wgpu::PassTargetKey =
    fret_wgpu::PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
const PALETTE_OPEN: &str = "showcase.palette.open";
const PALETTE_OPEN_PATH: &str = "showcase.palette_open";
const PALETTE_RESULTS_PATH: &str = "showcase.palette_results";
const EXPORT_PNG: &str = "fret-ui-app.command.export-png";
const EXPORT_JPEG: &str = "fret-ui-app.command.export-jpeg";
const RENAME_ROW: &str = "fret-ui-studio.outliner.rename";
const OPEN_STORY: &str = "showcase.story.";
const MENU_SELECTION: &str = "gallery.menu_selection";
const OUTLINER_SELECTION: &str = "gallery.outliner_selection";
const RENDER_QUALITY: &str = "gallery.render_quality";

const PALETTE_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "⌘⇧P"
} else {
    "Ctrl+Shift+P"
};

const GALLERY_CHROME: &str = include_str!("chrome.fret");
const GALLERY_THEMES: &str = include_str!("themes.fret");
const GALLERY_INSPECTOR: &str = include_str!("inspector.fret");
const GALLERY_OVERVIEW_WALL: &str = include_str!("overview_wall.fret");

const APP_SHOWCASE: &str = include_str!("app_showcase.fret");
const SHOWCASE: &str = include_str!("showcase.fret");
const OUTLINER_ROW: &str = include_str!("outliner_row.fret");
const REGISTRIES: &[(&str, &str)] = &[
    ("app", "fret-ui-app"),
    ("studio", "fret-ui-studio"),
    ("icons", "fret-ui-icons"),
    ("stories", "stories"),
];

fn text(value: &str) -> UiValue {
    UiValue::Str(Arc::from(value))
}

fn record(values: impl IntoIterator<Item = (&'static str, UiValue)>) -> UiValue {
    UiValue::Object(Arc::new(
        values
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    ))
}

fn set_list(store: &mut DataStore, name: &str, items: impl IntoIterator<Item = UiValue>) {
    let path = store.path(name);
    let _ = store.set(path, UiValue::List(items.into_iter().collect()));
}

fn set_str(store: &mut DataStore, name: &str, value: &str) -> bool {
    if let Some(path) = store.find_path(name)
        && store.get(path).and_then(UiValue::as_str) == Some(value)
    {
        return false;
    }
    let path = store.path(name);
    store.set(path, text(value))
}

fn set_bool(store: &mut DataStore, name: &str, value: bool) -> bool {
    if let Some(path) = store.find_path(name)
        && store.get(path).and_then(UiValue::as_bool) == Some(value)
    {
        return false;
    }
    let path = store.path(name);
    store.set(path, UiValue::Bool(value))
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len())
        .any(|window| window.eq_ignore_ascii_case(n))
}

fn format_usize_buf(buf: &mut [u8; 24], mut value: usize) -> &str {
    let mut idx = buf.len();
    if value == 0 {
        idx -= 1;
        buf[idx] = b'0';
    } else {
        while value > 0 {
            idx -= 1;
            buf[idx] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
    std::str::from_utf8(&buf[idx..]).unwrap_or("0")
}

fn format_frame_us_buf(buf: &mut [u8; 32], us: Option<u64>) -> &str {
    use std::fmt::Write as _;
    struct SliceWriter<'a> {
        buf: &'a mut [u8],
        len: usize,
    }
    impl std::fmt::Write for SliceWriter<'_> {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            let bytes = s.as_bytes();
            let end = self.len.saturating_add(bytes.len()).min(self.buf.len());
            let copy = end - self.len;
            self.buf[self.len..end].copy_from_slice(&bytes[..copy]);
            self.len = end;
            Ok(())
        }
    }
    let Some(us) = us else {
        return "—";
    };
    let mut writer = SliceWriter { buf, len: 0 };
    if us >= 1_000 {
        let _ = write!(writer, "{:.1} ms", us as f64 / 1_000.0);
    } else {
        let _ = write!(writer, "{us} µs");
    }
    let len = writer.len;
    std::str::from_utf8(&buf[..len]).unwrap_or("—")
}

fn seed_showcase_chrome(store: &mut DataStore) {
    publish_preview_matches(store, STUDIO_PREVIEW_MATCHES, STUDIO_ASSETS, "");
    publish_preview_matches(store, WORKSPACE_PREVIEW_MATCHES, WORKSPACE_ASSETS, "");
    let open = store.path(PALETTE_OPEN_PATH);
    let _ = store.set(open, UiValue::Bool(false));
    set_list(store, PALETTE_RESULTS_PATH, []);
    set_str(store, "showcase.theme", "dark");
    set_str(store, "showcase.density", "regular");
    set_str(store, "showcase.scale", "1x");
    set_str(store, "showcase.perf.cmds", "—");
    set_str(store, "showcase.perf.glyphs", "—");
    set_str(store, "showcase.perf.nodes", "—");
    set_str(store, "showcase.perf.wake", "Parked");
    set_str(store, "showcase.perf.alloc", "0 B target");
    set_str(store, "showcase.perf.frame_us", "—");
    set_str(
        store,
        "showcase.status",
        "Interactive showcase - click any control or switch view/theme/RTL",
    );
    set_str(
        store,
        "showcase.undo_shortcut",
        if cfg!(target_os = "macos") {
            "⌘Z"
        } else {
            "Ctrl+Z"
        },
    );
    set_str(store, "showcase.palette_shortcut", PALETTE_SHORTCUT);
    set_str(store, "showcase.chrome.palette_shortcut", PALETTE_SHORTCUT);
}

fn seed_gallery_store() -> DataStore {
    let mut store = DataStore::new();
    seed_showcase_chrome(&mut store);
    SettingsForm::seed(&mut store);
    set_str(&mut store, RENDER_QUALITY, "Balanced");
    stories::seed_disclosure(
        &mut store,
        [
            ("Overview", "Current preview"),
            ("History", "Recent exports"),
        ],
        [
            (1, "Preview", "PNG · sRGB · 1920 × 1080"),
            (2, "Output", "Keep the approved preview."),
        ],
    );
    set_list(
        &mut store,
        "gallery.export_columns",
        collections::EXPORT_COLUMNS
            .map(|(id, label)| record([("id", id.into()), ("label", text(label))])),
    );
    set_list(
        &mut store,
        "gallery.menu_items",
        [
            menu_item(1, "Duplicate", [("shortcut", text("D"))]),
            menu_item(2, "", [("separator", true.into())]),
            menu_item(
                3,
                "Include grid",
                [("kind", 1u64.into()), ("default_checked", false.into())],
            ),
            menu_item(
                4,
                "Export",
                [(
                    "items",
                    UiValue::List([menu_item(5, "PNG", []), menu_item(6, "JPEG", [])].into()),
                )],
            ),
            menu_item(7, "Archive", [("disabled", true.into())]),
        ],
    );
    set_str(&mut store, "showcase.export_query", "");
    store
}

fn menu_item(
    id: u64,
    label: &str,
    overrides: impl IntoIterator<Item = (&'static str, UiValue)>,
) -> UiValue {
    record(
        [
            ("id", id.into()),
            ("label", text(label)),
            ("shortcut", UiValue::Null),
            ("icon", UiValue::Null),
            ("variant", 0u64.into()),
            ("disabled", false.into()),
            ("checked", UiValue::Null),
            ("default_checked", UiValue::Null),
            ("group", UiValue::Null),
            ("kind", 0u64.into()),
            ("separator", false.into()),
            ("close_on_select", UiValue::Null),
            ("items", UiValue::List(Default::default())),
        ]
        .into_iter()
        .chain(overrides),
    )
}

fn custom_tags() -> Vec<CustomTagSpec> {
    [
        CONTROL_TAGS,
        fret_datetime::mount::DATETIME_TAGS,
        &[
            DATA_TABLE_TAG,
            DATA_GRID_TAG,
            fret_inspector::ModelInspectorParts::TAG_SPEC,
            fret_inspector::color::ColorPickerParts::STUDIO_TAG,
            fret_inspector::color::ColorPickerParts::tag("hdr_color_picker"),
            fret_inspector::asset::ASSET_PICKER_TAG,
        ],
        fret_devtools::DevToolsParts::TAGS,
    ]
    .concat()
}

fn palette_open(store: &DataStore) -> bool {
    store
        .find_path(PALETTE_OPEN_PATH)
        .and_then(|path| store.get(path))
        .and_then(UiValue::as_bool)
        == Some(true)
}

fn gallery_palette_panel(ui: &HostedSurface) -> Option<NodeId> {
    let wrapper = ui.tree.find_by_key(ui.root, "gallery_command_palette")?;
    ui.tree.find_by_key(wrapper, "command_palette_panel")
}

fn palette_panel(ui: &HostedSurface) -> Option<NodeId> {
    let panel = gallery_palette_panel(ui)?;
    ui.tree.opening_id(panel)?;
    ui.tree
        .surface_layers(ui.root)
        .any(|layer| layer.root == panel)
        .then_some(panel)
}

fn mount_showcase(
    id: SurfaceId,
    theme: GalleryTheme,
    blueprint: UiBlueprint,
    tags: &[CustomTagSpec],
    mounts: &mut BTreeMap<SurfaceId, MountedBundle>,
) -> Result<GallerySurface> {
    let mut ui = showcase_surface(id);
    set_str(&mut ui.store, "showcase.theme", theme.name());
    let mount = mount_gallery_blueprint(
        id,
        blueprint,
        tags,
        match id {
            APP_SURFACE => "AppShowcase",
            STUDIO_SURFACE => "StudioShowcase",
            DUAL_SURFACE => "DualShowcase",
            _ => return Err("not a showcase surface".into()),
        },
        &mut ui,
        MountOptions::default(),
    )?;
    ui.controls.attach(&mut ui.tree, &mut ui.store, &mount)?;
    if id != APP_SURFACE {
        attach_outliner_rows(&mut ui, &mount)?;
    }
    mounts.insert(id, mount);
    Ok((id, ui))
}

fn showcase_surface(id: SurfaceId) -> Box<HostedSurface> {
    let mut store = seed_gallery_store();
    if id != APP_SURFACE {
        StoryFixture::StudioWorkspace.seed(&mut store);
    }
    new_gallery_surface(store)
}

#[cfg(test)]
fn mount_gallery(
    id: SurfaceId,
    blueprint: UiBlueprint,
    tags: &[CustomTagSpec],
    entry: &str,
    store: DataStore,
    environment: EnvironmentScope,
) -> Result<(Box<HostedSurface>, MountedBundle)> {
    let mut ui = new_gallery_surface(store);
    let mount = mount_gallery_blueprint(
        id,
        blueprint,
        tags,
        entry,
        &mut ui,
        MountOptions::default().with(|options| options.environment = environment),
    )?;
    Ok((ui, mount))
}

fn mount_gallery_blueprint(
    id: SurfaceId,
    blueprint: UiBlueprint,
    tags: &[CustomTagSpec],
    entry: &str,
    ui: &mut HostedSurface,
    mut options: MountOptions,
) -> Result<MountedBundle> {
    register_gallery_commands(ui, id);
    let HostedSurface { tree, store, .. } = ui;
    let compiled = blueprint.compile(tags)?;
    assets::resolve_compiled_bundle_pngs(&compiled, store)?;
    options.track_changes = true;
    let mount = compiled.mount(tree, store, entry, options)?;
    ui.root = mount.root();
    install_palette_shortcuts(ui);
    Ok(mount)
}

// The modal intentionally excludes global bindings. Give its focus route only
// its own launcher bindings, retaining the authored aliases and command remaps.
fn install_palette_shortcuts(ui: &mut HostedSurface) {
    let Some(panel) = gallery_palette_panel(ui) else {
        return;
    };
    let catalog = fret_core::ShortcutCatalog::from_sources(
        ui.tree.shortcut_platform(),
        ui.tree.keymap(),
        ui.tree.commands(),
    );
    let bindings: Vec<_> = catalog.entries().iter()
        .filter(|entry| matches!(entry.owner(), fret_core::ShortcutOwner::MountedBinding(root) if root == ui.root))
        .filter_map(|entry| entry.binding())
        .filter(|binding| ui.store.action_interner().resolve(binding.action()) == Some(PALETTE_OPEN))
        .cloned().collect();
    // A story's modal search field also excludes global shortcuts. Forward just
    // the launcher to its focus route without claiming the story's modal layer.
    if let Some(stage) = ui.tree.find_by_key(ui.root, "story_stage") {
        for search in find_nodes_by_key(&ui.tree, stage, "command_palette_search") {
            ui.tree.install_keymap(search, bindings.clone());
        }
    }
    ui.tree.install_keymap(panel, bindings);
}

fn register_gallery_commands(ui: &mut HostedSurface, id: SurfaceId) {
    let HostedSurface { tree, store, .. } = ui;
    let open = store.action_interner_mut().intern(PALETTE_OPEN);
    tree.commands_mut()
        .register(CommandDescriptor::new(open, "Open command palette"));
    if id != STUDIO_SURFACE {
        for (name, label) in [(EXPORT_PNG, "Export PNG"), (EXPORT_JPEG, "Export JPEG")] {
            let action = store.action_interner_mut().intern(name);
            tree.commands_mut()
                .register(CommandDescriptor::new(action, label));
        }
    }
    if id != APP_SURFACE {
        let rename = store.action_interner_mut().intern(RENAME_ROW);
        tree.commands_mut().register(
            CommandDescriptor::new(rename, "Rename")
                .with_argument_resolver(|_, context| context.entity().cloned())
                .with_enablement(|_, context, args| {
                    context.tags().iter().any(|tag| tag.as_str() == "Outliner")
                        && args
                            .or_else(|| context.entity())
                            .and_then(UiValue::as_u64)
                            .is_some()
                }),
        );
    }
}

fn new_placeholder_surface(store: DataStore) -> Box<HostedSurface> {
    let mut tree = UiTree::new();
    let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
    Box::new(HostedSurface::new(
        tree,
        store,
        BaseRuntime::default(),
        root,
    ))
}

fn new_gallery_surface(store: DataStore) -> Box<HostedSurface> {
    Box::new(HostedSurface::new(
        UiTree::new(),
        store,
        BaseRuntime::default(),
        NodeId::default(),
    ))
}

fn showcase_fonts(headless: bool) -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    #[cfg(all(feature = "system-fonts", not(target_arch = "wasm32")))]
    if !headless {
        text = TextLayoutCache::with_system_fonts();
    }
    text.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    for bytes in [
        include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
        include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    ] {
        text.register_font_blob(Blob::new(Arc::new(bytes)));
    }
    if headless {
        let fonts = text.font_collection_mut();
        let sans = fonts
            .family_id("Noto Sans")
            .expect("bundled gallery sans font");
        let mono: &[u8] =
            include_bytes!("../../../../kits/fret-test/tests/fixtures/FiraMono-subset.ttf");
        let registered = fonts.register_fonts(Blob::new(Arc::new(mono)), None);
        for generic in [GenericFamily::SystemUi, GenericFamily::SansSerif] {
            fonts.set_generic_families(generic, std::iter::once(sans));
        }
        for generic in [GenericFamily::UiMonospace, GenericFamily::Monospace] {
            fonts.set_generic_families(generic, registered.iter().map(|(id, _)| *id).chain([sans]));
        }
    }
    text
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GalleryTheme {
    Dark,
    Light,
    Zinc,
    Blue,
    Rose,
    Amber,
    Pine,
    HighContrast,
}

impl GalleryTheme {
    fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Zinc => "zinc",
            Self::Blue => "blue",
            Self::Rose => "rose",
            Self::Amber => "amber",
            Self::Pine => "pine",
            Self::HighContrast => "high-contrast",
        }
    }

    fn system_theme(self) -> Theme {
        match self {
            Self::Light | Self::Pine => Theme::Light,
            Self::Dark
            | Self::Zinc
            | Self::Blue
            | Self::Rose
            | Self::Amber
            | Self::HighContrast => Theme::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GalleryDensity {
    Compact,
    Regular,
    Comfortable,
    Touch,
}

impl GalleryDensity {
    fn name(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Regular => "regular",
            Self::Comfortable => "comfortable",
            Self::Touch => "touch",
        }
    }
}

const STUDIO_PREVIEW_MATCHES: &str = "studio.gallery.preview.matches";
const WORKSPACE_PREVIEW_MATCHES: &str = "studio.workspace.preview.matches";

type PreviewAssets = [(u64, &'static str); 2];
const STUDIO_ASSETS: PreviewAssets = [(1, "Telescope"), (2, "Camera")];
const WORKSPACE_ASSETS: PreviewAssets = [(1, "Stage"), (2, "Camera rig")];

fn publish_preview_matches(store: &mut DataStore, path: &str, assets: PreviewAssets, query: &str) {
    set_list(
        store,
        path,
        assets
            .into_iter()
            .filter(|(_, label)| label.to_lowercase().contains(query))
            .map(|(id, label)| {
                record([
                    ("id", id.into()),
                    ("label", text(label)),
                    ("disabled", false.into()),
                ])
            }),
    );
}

fn preview_inventory(tree: &UiTree, root: NodeId) -> (&'static str, PreviewAssets) {
    if find_node_by_key(tree, root, "workspace-preview").is_some() {
        (WORKSPACE_PREVIEW_MATCHES, WORKSPACE_ASSETS)
    } else {
        (STUDIO_PREVIEW_MATCHES, STUDIO_ASSETS)
    }
}

fn sync_preview_results(
    tree: &mut UiTree,
    store: &mut DataStore,
    controls: &mut fret_base::BaseRuntime,
    root: NodeId,
    state: &mut PerfTelemetryState,
) -> Result<()> {
    let store_rev = store.value_revision();
    let results_node = match state.preview_results_node {
        Some((cached_root, Some(node)))
            if cached_root == root
                && tree.kind(node).is_some()
                && tree.key(node) == Some("asset_picker_results") =>
        {
            if state.last_preview_store_rev == Some(store_rev) {
                return Ok(());
            }
            Some(node)
        }
        Some((cached_root, None))
            if cached_root == root
                && state.last_preview_store_rev == Some(store_rev)
                && tree.dirty_nodes().is_empty()
                && !tree.has_dirty_visuals() =>
        {
            return Ok(());
        }
        _ => {
            let found = find_node_by_key(tree, root, "asset_picker_results");
            state.preview_results_node = Some((root, found));
            state.preview_workspace_cached = None;
            found
        }
    };
    state.last_preview_store_rev = Some(store_rev);
    let Some(control) = results_node.and_then(|node| controls.control(node)) else {
        return Ok(());
    };
    let is_workspace = match state.preview_workspace_cached {
        Some((cached_root, val)) if cached_root == root => val,
        _ => {
            let val = find_node_by_key(tree, root, "workspace-preview").is_some();
            state.preview_workspace_cached = Some((root, val));
            val
        }
    };
    let (path, assets) = if is_workspace {
        (WORKSPACE_PREVIEW_MATCHES, WORKSPACE_ASSETS)
    } else {
        (STUDIO_PREVIEW_MATCHES, STUDIO_ASSETS)
    };
    let matches = store
        .find_path(path)
        .and_then(|path| store.get(path))
        .and_then(UiValue::as_list);
    let rows = assets.map(|(id, label)| {
        matches
            .is_none_or(|items| {
                items.iter().any(|item| {
                    item.as_object()
                        .and_then(|item| item.get("id"))
                        .and_then(UiValue::as_u64)
                        == Some(id)
                })
            })
            .then_some((id, label))
    });
    if controls.tree_view(control).is_some_and(|view| {
        view.visible_typed_keys().cloned().eq(rows
            .iter()
            .flatten()
            .map(|(id, _)| fret_base::RowKey::Uint(*id)))
    }) {
        return Ok(());
    }
    controls.set_tree_view_rows_by_key(
        tree,
        store,
        control,
        rows.into_iter()
            .flatten()
            .map(|(id, label)| fret_base::TreeRow::new_typed(fret_base::RowKey::Uint(id), label)),
    )?;
    // A parked template has no result to announce until the next projection.
    if let Some(view) = controls.tree_view(control) {
        for (key, row) in view.row_slots() {
            if key.is_none() {
                for item in row.live_nodes() {
                    if tree
                        .control_semantics(item)
                        .is_some_and(|entry| entry.role == SemanticsRole::TreeItem)
                    {
                        tree.set_control_semantics(item, None);
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HudWakeStatus {
    Parked,
    Scheduled,
    Active,
}

impl HudWakeStatus {
    const fn label(self) -> &'static str {
        match self {
            Self::Parked => "Parked",
            Self::Scheduled => "Scheduled",
            Self::Active => "Active",
        }
    }
}

#[derive(Debug, Default)]
struct PerfTelemetryState {
    settled_draw_revision: u64,
    post_flush_store_revision: u64,
    telemetry_only_frame: bool,
    awaiting_telemetry_draw_rev: bool,
    last_frame_needs_snapshot: bool,
    business_activity: bool,
    deferred_telemetry: bool,
    synced_in_prepare: bool,
    last_wake: Option<HudWakeStatus>,
    last_cmds: Option<usize>,
    last_glyphs: Option<usize>,
    last_nodes: Option<usize>,
    last_frame_us: Option<u64>,
    last_export_query_rev: Option<u64>,
    last_outliner_store_rev: Option<u64>,
    last_outliner_keys: Vec<u64>,
    last_outliner_active: Option<u64>,
    outliner_paths_root: Option<NodeId>,
    live_sync_path: Option<fret_core::PathId>,
    preview_mesh_path: Option<fret_core::PathId>,
    preview_results_node: Option<(NodeId, Option<NodeId>)>,
    preview_workspace_cached: Option<(NodeId, bool)>,
    last_preview_store_rev: Option<u64>,
}

struct PaletteSession {
    launch: Arc<CommandContext>,
    presented: bool,
    commands: fret_core::CommandProjectionBuffers,
}

struct GalleryApp {
    #[cfg(feature = "hot-reload")]
    watch_enabled: bool,
    #[cfg(feature = "hot-reload")]
    watch: Option<Box<watch::Watch>>,
    mounts: BTreeMap<SurfaceId, MountedBundle>,
    palette_contexts: BTreeMap<SurfaceId, PaletteSession>,
    theme: GalleryTheme,
    density: GalleryDensity,
    text_scale_override: Option<f32>,
    rtl: bool,
    status: String,
    story_sources: BTreeMap<SurfaceId, String>,
    editors: BTreeMap<SurfaceId, Box<code_inspector::Inspector>>,
    parked_editors: BTreeMap<SurfaceId, Box<code_inspector::Inspector>>,
    last_frame_us: BTreeMap<SurfaceId, u64>,
    frame_started: BTreeMap<SurfaceId, Instant>,
    telemetry: BTreeMap<SurfaceId, PerfTelemetryState>,
    collections: GalleryCollections,
    settings: SettingsForm,
    toast_viewport: Option<fret_base::ControlId>,
    story_viewports: BTreeMap<SurfaceId, fret_base::ControlId>,
    motion: BTreeMap<SurfaceId, StoryMotion>,
    gallery_tints: BTreeMap<SurfaceId, color::GalleryTint>,
    inventories: BTreeMap<SurfaceId, fret_game::inventory::showcase::InventoryShowcase>,
    date_times: BTreeMap<SurfaceId, datetime::ScheduleMount>,
    story_surfaces: BTreeMap<String, SurfaceId>,
    pending_stories: BTreeMap<SurfaceId, stories::Story>,
    story_commands: Vec<(String, String)>,
    catalog_surface: Option<SurfaceId>,
    #[cfg(feature = "backend-wgpu")]
    uploaded_gpu_rev: u64,
    #[cfg(feature = "backend-cpu")]
    uploaded_cpu_rev: u64,
    #[cfg(test)]
    errors: Vec<String>,
    #[cfg(test)]
    fail_next_story_compile: Option<String>,
    #[cfg(test)]
    mock_clipboard: Option<MockClipboard>,
}

impl GalleryApp {
    fn scale_label(&self) -> &'static str {
        match self.text_scale_override {
            Some(s) if (s - 1.25).abs() < 0.01 => "1.25x",
            Some(s) if (s - 1.5).abs() < 0.01 => "1.5x",
            Some(s) if (s - 2.0).abs() < 0.01 => "2x",
            _ => "1x",
        }
    }

    fn sample_wake_status(
        &self,
        id: SurfaceId,
        tree: &UiTree,
        controls: &BaseRuntime,
        root: NodeId,
    ) -> HudWakeStatus {
        if self.motion.get(&id).is_some_and(StoryMotion::playing) {
            return HudWakeStatus::Active;
        }
        let mono_ns = tree.frame_monotonic_ns();
        match fret_host::HostSessionDriver::wake_demand(tree, controls, root, mono_ns).demand() {
            fret_core::WakeDemand::ContinuousFrame => HudWakeStatus::Active,
            fret_core::WakeDemand::OneShotDeadline { .. } => HudWakeStatus::Scheduled,
            fret_core::WakeDemand::Parked => HudWakeStatus::Parked,
        }
    }

    fn sync_perf_telemetry(
        &mut self,
        id: SurfaceId,
        root: NodeId,
        runtime: &mut UiSurfaceRuntime<'_>,
        has_business_work: bool,
    ) {
        let (tree, store, _, _, draw_list) = runtime.frame.reborrow().into_parts();
        let controls = &*runtime.controls;
        let draw_rev = draw_list.revision();
        let cmds = draw_list.commands().len();
        if draw_rev == 0 || cmds == 0 {
            let state = self.telemetry.entry(id).or_default();
            state.telemetry_only_frame = false;
            state.awaiting_telemetry_draw_rev = false;
            state.last_frame_needs_snapshot = true;
            return;
        }
        // Sample combined wake demand after business commits and BEFORE any telemetry store writes
        // so carousel timers, carets, animations, and wake leases are reported truthfully.
        let wake_status = self.sample_wake_status(id, tree, controls, root);
        let frame_us = self.last_frame_us.get(&id).copied();
        let state = self.telemetry.entry(id).or_default();
        if state.awaiting_telemetry_draw_rev && draw_rev != state.settled_draw_revision {
            // The previous frame was strictly telemetry-only; absorb its draw_list revision so it
            // cannot trigger an observer-effect feedback loop.
            state.settled_draw_revision = draw_rev;
            state.awaiting_telemetry_draw_rev = false;
        }
        // The host already drives active motion. Consume one deferred sample when
        // it stops, even if the focused editor still has a caret deadline.
        let animating = tree.has_active_animations();
        let settling = state.deferred_telemetry && !animating;
        let caret_only =
            tree.caret_redraw_after(root).is_some() && state.last_wake == Some(wake_status);
        state.deferred_telemetry = animating;
        if !has_business_work && !settling && (animating || caret_only) {
            state.telemetry_only_frame = false;
            state.last_frame_needs_snapshot = false;
            return;
        }
        if draw_rev == state.settled_draw_revision
            && state.last_wake == Some(wake_status)
            && state.last_frame_us == frame_us
        {
            // Steady-state fast path: return before `live_nodes()` scan or any formatting (0 B).
            state.telemetry_only_frame = false;
            state.last_frame_needs_snapshot = has_business_work || settling;
            return;
        }
        let glyphs = draw_list.glyphs().len();
        let nodes = self.mounts.get(&id).map_or(0, |m| m.live_nodes().count());
        let state = self.telemetry.entry(id).or_default();
        let mut changed = false;
        if state.last_cmds != Some(cmds) {
            let mut buf = [0u8; 24];
            changed |= set_str(
                store,
                "showcase.perf.cmds",
                format_usize_buf(&mut buf, cmds),
            );
            state.last_cmds = Some(cmds);
        }
        if state.last_glyphs != Some(glyphs) {
            let mut buf = [0u8; 24];
            changed |= set_str(
                store,
                "showcase.perf.glyphs",
                format_usize_buf(&mut buf, glyphs),
            );
            state.last_glyphs = Some(glyphs);
        }
        if state.last_nodes != Some(nodes) {
            let mut buf = [0u8; 24];
            changed |= set_str(
                store,
                "showcase.perf.nodes",
                format_usize_buf(&mut buf, nodes),
            );
            state.last_nodes = Some(nodes);
        }
        if state.last_wake != Some(wake_status) {
            changed |= set_str(store, "showcase.perf.wake", wake_status.label());
            state.last_wake = Some(wake_status);
        }
        changed |= set_str(store, "showcase.perf.alloc", "0 B target");
        if state.last_frame_us != frame_us {
            let mut buf = [0u8; 32];
            changed |= set_str(
                store,
                "showcase.perf.frame_us",
                format_frame_us_buf(&mut buf, frame_us),
            );
            state.last_frame_us = frame_us;
        }
        state.settled_draw_revision = draw_rev;
        if has_business_work || settling {
            // Mixed interactive + telemetry frame: NEVER swallow as telemetry-only; measure its
            // real frame time and allow one bounded settle redraw for its final metrics.
            state.telemetry_only_frame = false;
            state.awaiting_telemetry_draw_rev = false;
            state.last_frame_needs_snapshot = true;
        } else if changed {
            // Pure telemetry settle frame: paints the final snapshot once and parks.
            state.telemetry_only_frame = true;
            state.awaiting_telemetry_draw_rev = true;
            state.last_frame_needs_snapshot = false;
        } else {
            state.telemetry_only_frame = false;
            state.awaiting_telemetry_draw_rev = false;
            state.last_frame_needs_snapshot = false;
        }
    }

    fn sync_shared_state(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        let mut changed = false;
        changed |= set_str(&mut ui.store, "showcase.theme", self.theme.name());
        changed |= set_str(&mut ui.store, "showcase.density", self.density.name());
        changed |= set_str(&mut ui.store, "showcase.scale", self.scale_label());
        changed |= set_str(&mut ui.store, "showcase.status", &self.status);
        if let Some(path) = ui.store.find_path("studio.material_workbench.chord") {
            let chord = ui
                .tree
                .pending_key_chords()
                .find(|chord| chord.seat() == fret_core::SeatId::PRIMARY);
            if let Some(chord) = chord {
                let prefix = chord.label(ui.tree.shortcut_platform());
                if ui.store.get(path).and_then(UiValue::as_str) != Some(&prefix) {
                    changed |= ui.store.set(path, prefix.into());
                }
            } else if ui.store.get(path).and_then(UiValue::as_str) != Some("") {
                changed |= ui.store.set(path, "".into());
            }
        }
        if let Some(selection) = ui.store.find_path(OUTLINER_SELECTION) {
            let store_rev = ui.store.value_revision();
            let needs_outliner_sync = self.telemetry.get(&id).is_none_or(|state| {
                state.last_outliner_store_rev != Some(store_rev)
                    || state.outliner_paths_root != Some(ui.root)
            });
            if needs_outliner_sync {
                let cached_root = self.telemetry.get(&id).and_then(|s| s.outliner_paths_root);
                let (live_sync_path, preview_mesh_path) = if cached_root == Some(ui.root) {
                    let s = &self.telemetry[&id];
                    (s.live_sync_path, s.preview_mesh_path)
                } else {
                    let live_path = self.local_path(id, ui, "live_sync");
                    let mesh_path = self.local_path(id, ui, "preview_mesh");
                    let s = self.telemetry.entry(id).or_default();
                    s.outliner_paths_root = Some(ui.root);
                    s.live_sync_path = live_path;
                    s.preview_mesh_path = mesh_path;
                    (live_path, mesh_path)
                };
                let keys: Vec<u64> = ui
                    .store
                    .get(selection)
                    .and_then(UiValue::as_list)
                    .map(|items| items.iter().filter_map(UiValue::as_u64).collect())
                    .unwrap_or_default();
                let selected = {
                    let state = self.telemetry.entry(id).or_default();
                    let next = if keys == state.last_outliner_keys {
                        state.last_outliner_active.or_else(|| keys.last().copied())
                    } else {
                        keys.iter()
                            .copied()
                            .find(|key| !state.last_outliner_keys.contains(key))
                            .or_else(|| {
                                state
                                    .last_outliner_active
                                    .filter(|active| keys.contains(active))
                            })
                            .or_else(|| keys.last().copied())
                    };
                    state.last_outliner_keys = keys;
                    state.last_outliner_active = next;
                    next
                };
                if let Some(outline) = ui.tree.find_unique_by_key(ui.root, "outline-inline") {
                    ui.tree
                        .set_command_entity(outline, selected.map(UiValue::U64));
                }
                let label = if selected == Some(stories::CAMERA) {
                    "Camera Rig / 50 mm"
                } else {
                    selected
                        .and_then(StoryFixture::outliner_label)
                        .unwrap_or("Camera Rig / 50 mm")
                };
                let live = live_sync_path
                    .and_then(|path| ui.store.get(path))
                    .and_then(UiValue::as_bool)
                    != Some(false);
                if live {
                    let mesh_arc = preview_mesh_path
                        .and_then(|path| ui.store.get(path))
                        .and_then(|value| match value {
                            UiValue::Str(s) if !s.is_empty() => Some(Arc::clone(s)),
                            _ => None,
                        });
                    let current = mesh_arc.as_deref().unwrap_or(label);
                    changed |= set_str(&mut ui.store, "gallery.paused_preview_label", current);
                }
                changed |= set_str(&mut ui.store, "gallery.outliner_preview_label", label);
                self.telemetry
                    .entry(id)
                    .or_default()
                    .last_outliner_store_rev = Some(ui.store.value_revision());
            }
        }
        if let Some(motion) = self.motion.get(&id) {
            motion.publish(&mut ui.store);
        }
        if changed {
            self.telemetry.entry(id).or_default().business_activity = true;
        }
        if let Some(session) = self.palette_contexts.get_mut(&id) {
            let panel = palette_panel(ui);
            // The controlled flag precedes layer admission by one flush.
            if !palette_open(&ui.store) || (session.presented && panel.is_none()) {
                self.dismiss_palette(id, &mut ui.store);
                return;
            }
            session.presented |= panel.is_some();
            let launch = &session.launch;
            let context = panel
                .and_then(|panel| ui.tree.layer_command_context(panel, launch.seat()))
                .unwrap_or(launch);
            // Validate the route and resolve shortcut winners once for the whole batch.
            // Remaps and availability can change independently of store revisions.
            let commands = match panel {
                Some(panel) => {
                    ui.tree
                        .project_overlay_commands_into(panel, context, &mut session.commands)
                }
                None => ui
                    .tree
                    .project_commands_into(context, &mut session.commands),
            };
            let path = ui.store.path(PALETTE_RESULTS_PATH);
            let commands = commands.iter().filter(|row| {
                row.availability() != &CommandAvailability::Hidden
                    && ui
                        .store
                        .action_interner()
                        .resolve(row.action())
                        .is_some_and(|name| name != PALETTE_OPEN)
            });
            let disabled = |row: &fret_core::CommandProjection| {
                matches!(row.availability(), CommandAvailability::Disabled { .. })
            };
            if let Some(previous) = ui.store.get(path).and_then(UiValue::as_list) {
                let mut rows = previous.iter();
                if commands.clone().all(|row| {
                    rows.next().and_then(UiValue::as_object).is_some_and(|old| {
                        old.get("id").and_then(UiValue::as_u64) == Some(u64::from(row.action().0))
                            && old.get("label").and_then(UiValue::as_str) == Some(row.label())
                            && old.get("shortcut").and_then(UiValue::as_str) == row.shortcut()
                            && old.get("disabled").and_then(UiValue::as_bool) == Some(disabled(row))
                    })
                }) && rows.next().is_none()
                {
                    return;
                }
            }
            let rows = commands.map(|row| {
                record([
                    ("id", u64::from(row.action().0).into()),
                    ("label", text(row.label())),
                    ("shortcut", row.shortcut().map_or(UiValue::Null, text)),
                    ("detail", UiValue::Null),
                    ("disabled_reason", UiValue::Null),
                    ("icon", UiValue::Null),
                    ("keywords", UiValue::Null),
                    ("always_visible", UiValue::Bool(false)),
                    ("has_submenu", UiValue::Bool(false)),
                    ("disabled", UiValue::Bool(disabled(row))),
                ])
            });
            let rows = UiValue::List(rows.collect());
            let _ = ui.store.set(path, rows);
        }
    }

    fn dismiss_palette(&mut self, id: SurfaceId, store: &mut DataStore) {
        self.palette_contexts.remove(&id);
        let open = store.path(PALETTE_OPEN_PATH);
        let _ = store.set(open, UiValue::Bool(false));
        set_list(store, PALETTE_RESULTS_PATH, []);
    }

    fn pick_palette_command(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        action: ActionId,
        opening: &CommandContext,
        source: ChangeSource,
    ) {
        if let Some(panel) = palette_panel(ui)
            && ui
                .tree
                .execute_overlay_command(panel, action, opening, None, source)
        {
            self.dismiss_palette(id, &mut ui.store);
        }
    }

    fn set_local(&self, id: SurfaceId, ui: &mut HostedSurface, name: &str, value: UiValue) {
        if let Some(path) = self.local_path(id, ui, name) {
            let _ = ui.store.set(path, value);
        }
    }

    fn local_path(
        &self,
        id: SurfaceId,
        ui: &HostedSurface,
        name: &str,
    ) -> Option<fret_core::PathId> {
        let mount = self.mounts.get(&id)?;
        [
            "workspace_page",
            "studio_gallery",
            "collections_page",
            "gallery_section_title",
        ]
        .into_iter()
        .filter_map(|key| find_node_by_key(&ui.tree, ui.root, key))
        .find_map(|scope| {
            mount
                .state_path(Some(scope), name)
                .or_else(|| mount.module_local_path(&ui.store, scope, name))
        })
        .or_else(|| {
            mount
                .live_nodes()
                .find_map(|node| mount.state_path(Some(node), name))
        })
    }

    fn get_local_str<'a>(
        &self,
        id: SurfaceId,
        ui: &'a HostedSurface,
        name: &str,
    ) -> Option<&'a str> {
        ui.store.get(self.local_path(id, ui, name)?)?.as_str()
    }

    fn viewport(&self, id: SurfaceId) -> Option<fret_base::ControlId> {
        if id == APP_SURFACE {
            self.toast_viewport
        } else {
            self.story_viewports.get(&id).copied()
        }
    }

    fn push_toast(
        &self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        message: &str,
        timeout: Option<Duration>,
    ) {
        if let Some(viewport) = self.viewport(id) {
            let _ = ui.controls.push_toast(
                &mut ui.tree,
                viewport,
                Toast::new(message).with_timeout(timeout),
            );
        }
    }

    fn compile_lazy_story(
        &mut self,
        _id: SurfaceId,
        story: &stories::Story,
    ) -> Result<(UiBlueprint, Option<String>)> {
        #[cfg(test)]
        if let Some(target_id) = self
            .fail_next_story_compile
            .take_if(|id| id == &story.header.id)
        {
            return Err(format!("injected compile failure for `{target_id}`").into());
        }
        #[cfg(feature = "hot-reload")]
        if let Some(watch) = &mut self.watch {
            return watch.compile(_id);
        }
        Ok((
            compile_story(story)?,
            code_highlight::load_story_source(story.uri.rel_path()),
        ))
    }

    fn ensure_story_mounted(&mut self, id: SurfaceId, ui: &mut HostedSurface) -> Result<bool> {
        let Some(story) = self.pending_stories.get(&id).cloned() else {
            return Ok(false);
        };
        let (blueprint, source) = self.compile_lazy_story(id, &story).map_err(|error| {
            format!(
                "story `{}` ({}): {error}",
                story.header.id,
                story.uri.as_str()
            )
        })?;
        let (mut mounted_ui, mount) =
            mount_story_blueprint(id, &story, blueprint).map_err(|error| {
                format!(
                    "story `{}` ({}): {error}",
                    story.header.id,
                    story.uri.as_str()
                )
            })?;
        register_story_commands(&mut mounted_ui, &self.story_commands);
        // Complete ALL fallible state construction on temporary values BEFORE mutating `ui` or `self`.
        let schedule = if story.header.id == "app.datetime" {
            Some(datetime::ScheduleMount::new(&mut mounted_ui.tree, &mount)?)
        } else {
            None
        };
        let inventory = if story.header.id == "game.combat-and-rpg" {
            Some(fret_game::inventory::showcase::InventoryShowcase::mount(
                &mut mounted_ui.store,
                fret_core::SeatId::PRIMARY,
            ))
        } else {
            None
        };
        let viewport = mount
            .live_nodes()
            .find(|&node| mount.tag(node) == Some("toast_viewport"))
            .and_then(|node| mounted_ui.controls.control(node));

        // Commit atomically: install content in place (preserving host clock, driver_time, wake
        // callbacks, and clearing cached window_environment so the host's real environment sync
        // applies theme/RTL/reduced_motion/font_scale/DPI on frame 1).
        let (tree, store, controls, root) = mounted_ui.into_parts();
        ui.install_content(tree, store, controls, root);
        if matches!(
            story.header.id.as_str(),
            "studio.gallery" | "studio.workspace"
        ) {
            self.gallery_tints.insert(id, Default::default());
        }
        if let Some(inventory) = inventory {
            self.inventories.insert(id, inventory);
        }
        if let Some(schedule) = schedule {
            self.date_times.insert(id, schedule);
        }
        let action = format!("{OPEN_STORY}{}", story.header.id);
        self.story_surfaces.insert(action, id);
        if story.header.fixture == Some(StoryFixture::AppCraft) {
            self.motion.insert(id, StoryMotion::default());
        }
        if let Some(viewport) = viewport {
            self.story_viewports.insert(id, viewport);
        }
        if let Some(raw) = source {
            self.story_sources.insert(id, raw);
            self.editors.remove(&id);
            self.parked_editors.remove(&id);
        }
        self.mounts.insert(id, mount);
        self.pending_stories.remove(&id);
        self.sync_shared_state(id, ui);
        Ok(true)
    }

    fn finish_presented_telemetry(&mut self, surface: SurfaceId) -> Vec<HostCommand> {
        let state = self.telemetry.entry(surface).or_default();
        let was_telemetry_only = std::mem::take(&mut state.telemetry_only_frame);
        if let Some(started) = self.frame_started.remove(&surface)
            && !was_telemetry_only
        {
            self.last_frame_us
                .insert(surface, started.elapsed().as_micros() as u64);
        }
        if std::mem::take(&mut state.last_frame_needs_snapshot) {
            return vec![HostCommand::Redraw(surface)];
        }
        Vec::new()
    }

    fn advance_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
    ) -> bool {
        let elapsed = Duration::from_secs_f32(input.delta_seconds.max(0.0));
        if id == APP_SURFACE {
            self.collections.frame(input);
        }
        let playing = self.motion.get_mut(&id).is_some_and(|motion| {
            if motion.playing() {
                let delta = if ui.tree.reduced_motion() {
                    StoryMotion::DURATION_MS
                } else {
                    elapsed.as_secs_f64() * 1000.0
                };
                motion.advance(delta);
            }
            motion.playing()
        });
        playing
            || self.viewport(id).is_some_and(|viewport| {
                ui.controls
                    .toast_presentations(viewport)
                    .any(|entry| matches!(entry.timer(), ToastTimer::Running(_)))
            })
    }
}

impl HostApp for GalleryApp {
    #[cfg(feature = "hot-reload")]
    fn ready(&mut self, proxy: fret_host::HostEventProxy) {
        if self.watch_enabled {
            let watched: Vec<_> = self
                .mounts
                .keys()
                .copied()
                .chain(self.pending_stories.keys().copied())
                .collect();
            match watch::Watch::new(proxy, watched) {
                Ok(watch) => self.watch = Some(Box::new(watch)),
                Err(error) => eprintln!("gallery watcher could not start: {error}"),
            }
        }
    }

    fn frame_mounts(&mut self, id: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        self.mounts.get_mut(&id).into_iter()
    }

    fn paint_overlay(&mut self, id: SurfaceId) -> Option<&mut dyn fret_core::paint::PaintOverlay> {
        let editor = self.editors.get_mut(&id)?;
        editor.surface.mount_overlay(editor.node);
        Some(&mut editor.surface)
    }

    fn on_surface_destroyed(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        self.editors.remove(&id);
        self.parked_editors.remove(&id);
        ui.clear_custom_ime();
    }

    fn sync_custom_ime(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        text: &mut TextLayoutCache,
    ) {
        if let Some(editor) = self.editors.get_mut(&id) {
            editor.sync_custom_ime(ui, text);
        } else if ui.custom_ime().is_some() {
            ui.clear_custom_ime();
        }
    }

    fn publish_custom_text_a11y(
        &mut self,
        id: SurfaceId,
        ui: &HostedSurface,
        text: &mut TextLayoutCache,
        bridge: &mut fret_host::a11y::Accessibility,
    ) {
        if let Some(editor) = self.editors.get_mut(&id) {
            editor.prepare_projection(text);
            let _ = editor.bridge.publish(
                &ui.tree,
                bridge,
                &editor.surface,
                editor.surface.scroll_offset(),
            );
        }
    }
    fn custom_text_action(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        node: NodeId,
        action: fret_core::text::TextA11yAction,
    ) -> bool {
        self.editors
            .get_mut(&id)
            .filter(|e| e.node == node)
            .is_some_and(|editor| {
                editor
                    .bridge
                    .accessibility(&mut editor.surface, action)
                    .is_ok()
                    && editor.refresh(ui, false)
            })
    }
    fn reveal_custom_text(&mut self, id: SurfaceId, ui: &mut HostedSurface, node: NodeId) -> bool {
        self.editors
            .get_mut(&id)
            .filter(|e| e.node == node)
            .is_some_and(|editor| editor.refresh(ui, true))
    }
    fn custom_text_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        node: NodeId,
        request: fret_core::text::TextInputRequest,
    ) -> std::result::Result<fret_core::text::TextInputOutcome, fret_core::text::TextInputError>
    {
        let editor = self
            .editors
            .get_mut(&id)
            .filter(|e| e.node == node)
            .ok_or(fret_core::text::TextInputError::Unavailable)?;
        let outcome = editor.bridge.apply_input(&mut editor.surface, request)?;
        editor.refresh(ui, true);
        Ok(outcome)
    }

    fn flush_surface_mounts(
        &mut self,
        id: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> std::result::Result<(), BlueprintError> {
        if !self.mounts.contains_key(&id) {
            return Ok(());
        }
        if !runtime.is_layout_feedback() {
            if id == DUAL_SURFACE
                && let Some(mount) = self.mounts.get_mut(&id)
            {
                self.settings.refresh(runtime.frame.store_mut(), mount);
            }
            if id == APP_SURFACE {
                let store = runtime.frame.store_mut();
                let store_rev = store.value_revision();
                let needs_export_sync = self
                    .telemetry
                    .get(&id)
                    .is_none_or(|state| state.last_export_query_rev != Some(store_rev));
                if needs_export_sync {
                    let query_arc = store
                        .find_path("showcase.export_query")
                        .and_then(|path| store.get(path))
                        .and_then(|value| match value {
                            UiValue::Str(s) => Some(Arc::clone(s)),
                            _ => None,
                        });
                    let query = query_arc.as_deref().unwrap_or_default().trim();
                    for ((_, name, _), path) in collections::EXPORTS
                        .into_iter()
                        .zip(["showcase.export_review", "showcase.export_draft"])
                    {
                        let matches = contains_ascii_ignore_case(name, query);
                        if let Some(existing) = store.find_path(path)
                            && store.get(existing).and_then(UiValue::as_bool) == Some(matches)
                        {
                            continue;
                        }
                        let path = store.path(path);
                        let _ = store.set(path, matches.into());
                    }
                    self.telemetry.entry(id).or_default().last_export_query_rev =
                        Some(store.value_revision());
                }
            }
            if let Some(tint) = self.gallery_tints.get_mut(&id) {
                let (tree, store) = runtime.frame.tree_store_mut();
                tint.capture(tree, store);
            }
            let mount_root = self.mounts[&id].root();
            let has_business_work = {
                let store = runtime.frame.store();
                let tree = runtime.frame.tree();
                let state = self.telemetry.entry(id).or_default();
                let store_changed = store.value_revision() != state.post_flush_store_revision;
                let pending_pub = store.has_pending_publication(tree);
                // Motion can enqueue pure paint and hit-test invalidations before the flush.
                let tree_dirty = tree.dirty_nodes().iter().any(|&node| {
                    tree.dirty_flags(node).intersects(
                        fret_core::DirtyFlags::STYLE
                            | fret_core::DirtyFlags::LAYOUT
                            | fret_core::DirtyFlags::A11Y,
                    )
                });
                let activity = std::mem::take(&mut state.business_activity);
                activity || store_changed || pending_pub || tree_dirty
            };
            self.sync_perf_telemetry(id, mount_root, runtime, has_business_work);
        }
        let Some(mount) = self.mounts.get_mut(&id) else {
            return Ok(());
        };
        if !runtime.is_layout_feedback()
            && let Some(editor) = self.editors.get_mut(&id)
        {
            editor.tick_drag(runtime, mount.root());
        }
        let mut collection_error = None;
        let mut editor_removed = false;
        let mut schedule = self.date_times.get_mut(&id);
        runtime.flush_with_mount_deltas([&mut *mount], |tree, store, mount, delta| {
            if let Some(source) = self.story_sources.get(&id)
                && code_inspector::sync_mount(
                    self.editors.entry(id),
                    self.parked_editors.entry(id),
                    tree,
                    delta,
                    source,
                    self.theme,
                )
            {
                editor_removed = true;
            }
            if let Some(schedule) = schedule.as_deref_mut() {
                schedule.sync(tree, mount, delta);
            }
            if id == APP_SURFACE
                && let Err(error) = self.collections.apply_delta(tree, store, mount, delta)
            {
                collection_error.get_or_insert(error);
            }
        })?;
        if editor_removed && !self.editors.contains_key(&id) {
            set_bool(runtime.frame.store_mut(), code_inspector::MODIFIED, false);
        }
        if runtime.has_flushed() {
            let (tree, store) = runtime.frame.tree_store_mut();
            if let Some(schedule) = schedule {
                schedule.project(tree, store, mount);
            }
            let mount_root = mount.root();
            sync_preview_results(
                tree,
                store,
                runtime.controls,
                mount_root,
                self.telemetry.entry(id).or_default(),
            )
            .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?;
            let _ = runtime.controls.take_delta();
        }
        if let Some(error) = collection_error {
            return Err(error);
        }
        if let Some(editor) = self.editors.get_mut(&id) {
            if runtime.is_layout_feedback() {
                editor.prepare(runtime, mount.root(), self.theme);
            } else {
                let (tree, store) = runtime.frame.tree_store_mut();
                editor.publish(tree, store);
            }
        }
        if id == APP_SURFACE && runtime.is_layout_feedback() {
            self.collections
                .sync(runtime, mount)
                .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?;
        }
        let state = self.telemetry.entry(id).or_default();
        state.post_flush_store_revision = runtime.frame.store_mut().value_revision();
        if !runtime.is_layout_feedback() {
            state.synced_in_prepare = false;
        }
        Ok(())
    }

    fn environment(&mut self, _id: SurfaceId, preferences: &mut HostEnvironment) {
        preferences.theme = Some(self.theme.system_theme());
        preferences.high_contrast = self.theme == GalleryTheme::HighContrast;
        preferences.locale = Some(if self.rtl { "ar" } else { "en-US" }.to_owned());
        if let Some(scale) = self.text_scale_override {
            preferences.text_scale_factor = scale;
        }
    }

    fn prepare_surface(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        if let Err(error) = self.ensure_story_mounted(id, ui) {
            let message = format!("gallery lazy mount {id:?}: {error}");
            self.status = message.clone();
            self.on_error(HostWindowId::PRIMARY, &message);
        }
        // Sync shared theme/density/scale/status before the very first frame flush so activating
        // a hidden or parked surface renders with the current theme on frame 0 with zero FOWT.
        if self.mounts.contains_key(&id) {
            self.sync_shared_state(id, ui);
            self.telemetry.entry(id).or_default().synced_in_prepare = true;
        }
    }

    fn before_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        gpu: &mut fret_host::session::SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        if let Err(error) = assets::sync_new_wgpu_textures(
            &gpu.device,
            &gpu.queue,
            &mut gpu.renderer,
            &mut self.uploaded_gpu_rev,
        ) {
            let message = format!("gallery texture sync {id:?}: {error}");
            self.status = message.clone();
            self.on_error(HostWindowId::PRIMARY, &message);
        }
        let mut requests = FrameRequests::default();
        let mut reloaded = false;
        #[cfg(feature = "hot-reload")]
        {
            let rev_before = ui.store.value_revision();
            if let Err(error) = self.reload_changed(id, ui) {
                let message = format!("gallery reload {id:?}: {error}");
                self.status = message.clone();
                self.on_error(HostWindowId::PRIMARY, &message);
            } else {
                reloaded =
                    ui.store.value_revision() != rev_before || !ui.tree.dirty_nodes().is_empty();
            }
        }
        self.frame_started.insert(id, Instant::now());
        let active_motion = self.advance_frame(id, ui, input);
        if active_motion {
            requests.redraw = RedrawPolicy::Continuous;
            self.telemetry.entry(id).or_default().business_activity = true;
        }
        let already_synced = self
            .telemetry
            .get_mut(&id)
            .is_some_and(|state| std::mem::take(&mut state.synced_in_prepare));
        if !already_synced || reloaded || active_motion {
            self.sync_shared_state(id, ui);
        }
        requests
    }

    #[cfg(feature = "backend-cpu")]
    fn before_cpu_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        cpu: &mut fret_host::session::SharedCpuContext,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        if assets::current_revision() != self.uploaded_cpu_rev
            && let Err(error) =
                assets::sync_new_cpu_textures(cpu.renderer_mut(), &mut self.uploaded_cpu_rev)
        {
            let message = format!("gallery cpu texture sync {id:?}: {error}");
            self.status = message.clone();
            self.on_error(HostWindowId::PRIMARY, &message);
        }
        let mut requests = FrameRequests::default();
        let mut reloaded = false;
        #[cfg(feature = "hot-reload")]
        {
            let rev_before = ui.store.value_revision();
            if let Err(error) = self.reload_changed(id, ui) {
                let message = format!("gallery reload {id:?}: {error}");
                self.status = message.clone();
                self.on_error(HostWindowId::PRIMARY, &message);
            } else {
                reloaded =
                    ui.store.value_revision() != rev_before || !ui.tree.dirty_nodes().is_empty();
            }
        }
        self.frame_started.insert(id, Instant::now());
        let active_motion = self.advance_frame(id, ui, input);
        if active_motion {
            requests.redraw = RedrawPolicy::Continuous;
            self.telemetry.entry(id).or_default().business_activity = true;
        }
        let already_synced = self
            .telemetry
            .get_mut(&id)
            .is_some_and(|state| std::mem::take(&mut state.synced_in_prepare));
        if !already_synced || reloaded || active_motion {
            self.sync_shared_state(id, ui);
        }
        requests
    }

    #[cfg(feature = "backend-wgpu")]
    fn presented(
        &mut self,
        surface: SurfaceId,
        _window: HostWindowId,
        _stats: fret_wgpu::FrameStats,
    ) -> Vec<HostCommand> {
        self.finish_presented_telemetry(surface)
    }

    #[cfg(feature = "backend-cpu")]
    fn cpu_presented(
        &mut self,
        surface: SurfaceId,
        _window: HostWindowId,
        _stats: fret_cpu::CpuFrameStats,
    ) -> Vec<HostCommand> {
        self.finish_presented_telemetry(surface)
    }

    fn intercept_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        self.intercept_input_for_device(id, ui, fret_core::InputDeviceId::DEFAULT, event)
    }
    fn intercept_input_for_device(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        device: fret_core::InputDeviceId,
        event: &InputEvent,
    ) -> bool {
        if let Some(editor) = self.editors.get_mut(&id) {
            editor.bridge.observe_device_input(&ui.tree, device, event);
        }
        if id == APP_SURFACE && self.collections.input_before(&mut ui.tree, event) {
            ui.tree.request_anim_frame(ui.root);
            return true;
        }
        if matches!(event, InputEvent::KeyDown { stroke, .. }
            if matches!(stroke.key, fret_core::KeyCode::Arrow(fret_core::NavDirection::Down | fret_core::NavDirection::Up) | fret_core::KeyCode::Home | fret_core::KeyCode::End | fret_core::KeyCode::Enter) && !stroke.modifiers.shortcut())
            && let Some(focused) = ui
                .tree
                .focused_for_seat(ui.tree.seat_for_input(event, device))
            && ui
                .tree
                .authored_semantics(focused)
                .and_then(|node| node.label.as_deref())
                == Some("Search assets")
            && let Some(results) = find_node_by_key(&ui.tree, ui.root, "asset_picker_results")
        {
            let seat = ui.tree.seat_for_input(event, device);
            let _ = ui.tree.navigate_focus_for_seat(ui.root, seat, results);
        }
        if matches!(event, InputEvent::KeyDown { .. })
            && let Some(focused) = ui
                .tree
                .focused_for_seat(ui.tree.seat_for_input(event, device))
            && let Some(view) = ui
                .controls
                .control(focused)
                .and_then(|id| ui.controls.tree_view(id))
        {
            let entity = ui
                .tree
                .semantic_node(focused)
                .and_then(|node| node.active_descendant)
                .and_then(|row| view.row_typed_key(row))
                .map(fret_base::RowKey::to_value);
            ui.tree.set_command_entity(focused, entity);
        }
        false
    }

    fn handle_semantic_action(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        request: fret_core::semantics::SemanticActionRequest,
    ) -> bool {
        if let Some(tint) = self.gallery_tints.get_mut(&id) {
            match tint.semantic(ui, request) {
                Ok(true) => return true,
                Ok(false) => {}
                Err(error) => self.status = error.to_string(),
            }
        }
        if let Some(schedule) = self.date_times.get_mut(&id)
            && schedule.semantic(ui, &self.mounts[&id], request)
        {
            return true;
        }
        if id == APP_SURFACE
            && self
                .collections
                .semantic_action(&mut ui.tree, ui.root, request)
        {
            ui.tree.request_anim_frame(ui.root);
            return true;
        }
        false
    }

    fn on_actions(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        clipboard: &mut ClipboardService,
        text_cache: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let mut commands = Vec::new();
        if let Some(editor) = self.editors.get_mut(&id)
            && let Some(event) = event
        {
            #[cfg(test)]
            if let Some(mock) = self.mock_clipboard.as_mut() {
                editor.input(ui, event, response, mock, text_cache);
            } else {
                editor.input(ui, event, response, clipboard, text_cache);
            }
            #[cfg(not(test))]
            editor.input(ui, event, response, clipboard, text_cache);
        }
        if id == APP_SURFACE
            && let Some(event) = event
        {
            self.collections
                .input_after(&mut ui.tree, ui.root, event, response);
        }
        if let Some(schedule) = self.date_times.get_mut(&id)
            && let Some(event) = event
        {
            schedule.input(ui, &self.mounts[&id], event, response);
        }
        if let Some(tint) = self.gallery_tints.get_mut(&id)
            && let Some(event) = event
            && let Err(error) = tint.input(ui, event, response)
        {
            self.status = error.to_string();
        }
        if !response.consumed
            && let Some(event) = event
            && let Some(inventory) = self.inventories.get_mut(&id)
            && inventory.shortcut(&ui.tree, &mut ui.store, event)
        {
            response.consumed = true;
            ui.tree.request_anim_frame(ui.root);
        }
        for published in ui.take_published_actions() {
            if !published.is_deliverable_in(&ui.tree) {
                continue;
            }
            if let Some(tint) = self.gallery_tints.get_mut(&id) {
                match tint.action(ui, &self.mounts[&id], &published) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => self.status = error.to_string(),
                }
            }
            let action = published.action;
            if let Some(inventory) = self.inventories.get_mut(&id)
                && let UiAction::Trigger { action: key, .. } = &action
                && ui
                    .store
                    .action_interner()
                    .resolve(*key)
                    .is_some_and(|name| name.starts_with("combat.inventory."))
            {
                if let Some(node) =
                    inventory.route(&ui.tree, &mut ui.store, std::slice::from_ref(&action))
                {
                    let _ = ui.tree.set_focus_in(ui.root, node);
                }
                ui.tree.request_anim_frame(ui.root);
                continue;
            }
            if let UiAction::SetPath {
                path,
                mode,
                phase: EditPhase::Commit,
                channel: None,
                ..
            } = &action
                && let Some(
                    name @ (OUTLINER_SELECTION
                    | RENDER_QUALITY
                    | "showcase.export_query"
                    | code_inspector::QUERY),
                ) = ui.store.resolve_path(*path)
            {
                let proposed = ui
                    .store
                    .public_value(*path)
                    .and_then(|baseline| mode.apply_to(baseline));
                let selection = match name {
                    OUTLINER_SELECTION => "Scene object selection",
                    RENDER_QUALITY => "Render quality",
                    code_inspector::QUERY => "Source search",
                    _ => "Export search",
                };
                let outcome = proposed
                    .filter(|value| {
                        ui.store.public_value(*path) == Some(value)
                            || ui.store.set(*path, value.clone())
                    })
                    .zip(ui.store.revision(*path))
                    .map_or_else(
                        || {
                            self.status = format!("{selection} was rejected by the host Store");
                            WriteOutcome::Rejected(WriteRejection::new(
                                "gallery.selection.invalid".into(),
                                self.status.as_str().into(),
                            ))
                        },
                        |(canonical, revision)| WriteOutcome::Accepted {
                            canonical,
                            revision,
                        },
                    );
                if let Some(key) = ui.controls.edit_key_for_action(&action) {
                    ui.controls
                        .acknowledge_write(&mut ui.tree, &mut ui.store, key, outcome);
                }
                continue;
            }
            let UiAction::Trigger {
                action: action_id,
                payload,
                source,
                source_kind,
                seat,
                command_context,
                ..
            } = action
            else {
                continue;
            };
            let Some(name) = ui.store.action_interner().resolve(action_id) else {
                continue;
            };
            let name = name.to_owned();
            let arg = payload.as_ref().and_then(UiValue::as_str).unwrap_or("");
            if let Some(motion) = self.motion.get_mut(&id) {
                motion.apply_action(&name, arg);
            }
            if let Some(schedule) = self.date_times.get_mut(&id)
                && schedule.action(&mut ui.store, &name, arg)
            {
                continue;
            }
            match name.as_str() {
                "studio.gallery.tint.save" => {
                    if let Some(tint) = self.gallery_tints.get_mut(&id)
                        && let Err(error) = tint.save(ui)
                    {
                        self.status = error.to_string();
                    }
                }
                "studio.gallery.tint.open" => {
                    let mut open = || -> Result<()> {
                        let tint = self
                            .gallery_tints
                            .get_mut(&id)
                            .ok_or("Missing tint controller")?;
                        let color = payload
                            .as_ref()
                            .and_then(UiValue::as_color)
                            .ok_or("Missing color picker value")?;
                        tint.open(ui, &self.mounts[&id], source, color)
                    };
                    self.status = match open() {
                        Ok(()) => "Color picker opened".into(),
                        Err(error) => error.to_string(),
                    };
                }
                "studio.gallery.tint.close" => {
                    if let Some(tint) = self.gallery_tints.get_mut(&id)
                        && let Err(error) = tint.close(ui)
                    {
                        self.status = error.to_string();
                    }
                }
                "studio.gallery.preview.search" | "studio.workspace.preview.search" => {
                    let query = arg.trim().to_lowercase();
                    let (path, assets) = preview_inventory(&ui.tree, ui.root);
                    publish_preview_matches(&mut ui.store, path, assets, &query);
                }
                story if story.starts_with(OPEN_STORY) => {
                    if let Some(&target) = self.story_surfaces.get(story) {
                        self.status = format!("Story -> {}", story.trim_start_matches(OPEN_STORY));
                        commands.push(HostCommand::Show(target));
                        commands.push(HostCommand::Redraw(target));
                    }
                }
                "showcase.open_story" => {
                    let key = format!("{OPEN_STORY}{arg}");
                    if let Some(&target) = self.story_surfaces.get(&key) {
                        self.status = format!("Story -> {arg}");
                        commands.push(HostCommand::Show(target));
                        commands.push(HostCommand::Redraw(target));
                    }
                }
                "showcase.view" => {
                    let target = match arg {
                        "studio" => STUDIO_SURFACE,
                        "dual" => DUAL_SURFACE,
                        "catalog" => self.catalog_surface.unwrap_or(APP_SURFACE),
                        _ => APP_SURFACE,
                    };
                    self.status = format!("Switched view -> {arg}");
                    commands.push(HostCommand::Show(target));
                    commands.push(HostCommand::Redraw(target));
                }
                "showcase.theme" => {
                    self.theme = match arg {
                        "light" => GalleryTheme::Light,
                        "zinc" => GalleryTheme::Zinc,
                        "blue" => GalleryTheme::Blue,
                        "rose" => GalleryTheme::Rose,
                        "amber" => GalleryTheme::Amber,
                        "pine" => GalleryTheme::Pine,
                        "high-contrast" => GalleryTheme::HighContrast,
                        _ => GalleryTheme::Dark,
                    };
                    self.status = format!("Theme -> {}", self.theme.name());
                    commands.extend(self.mounts.keys().copied().map(HostCommand::Redraw));
                }
                "showcase.density" => {
                    self.density = match arg {
                        "compact" => GalleryDensity::Compact,
                        "comfortable" => GalleryDensity::Comfortable,
                        "touch" => GalleryDensity::Touch,
                        _ => GalleryDensity::Regular,
                    };
                    self.status = format!("Density -> {}", self.density.name());
                    commands.extend(self.mounts.keys().copied().map(HostCommand::Redraw));
                }
                "showcase.scale" => {
                    let scale = match arg {
                        "1.25x" => 1.25,
                        "1.5x" => 1.5,
                        "2x" => 2.0,
                        _ => 1.0,
                    };
                    self.text_scale_override = Some(scale);
                    self.status = format!("Scale -> {arg}");
                    commands.extend(self.mounts.keys().copied().map(HostCommand::Redraw));
                }
                "showcase.inspector.next" | "showcase.inspector.previous" => {
                    if let Some(editor) = self.editors.get_mut(&id) {
                        editor.find(ui, name.ends_with("next"), text_cache);
                    }
                }
                "showcase.inspector.reset_code" => {
                    self.parked_editors.remove(&id);
                    if let Some(editor) = self.editors.get_mut(&id)
                        && editor.reset(ui, text_cache)
                    {
                        self.status = "Reset @fret(1) story source".into();
                    }
                }
                "showcase.inspector.copy_code" => {
                    let live = self.editors.get(&id).map(|editor| editor.current_source());
                    let source = live
                        .as_deref()
                        .or_else(|| self.story_sources.get(&id).map(String::as_str));
                    if let Some(source) = source {
                        #[cfg(test)]
                        let copied = if let Some(mock) = self.mock_clipboard.as_mut() {
                            fret_host::text_surface::ClipboardPort::set_text(mock, source)
                        } else {
                            clipboard.set_text(source).is_ok()
                        };
                        #[cfg(not(test))]
                        let copied = clipboard.set_text(source).is_ok();
                        self.status = if copied {
                            "Copied @fret(1) story source to clipboard".into()
                        } else {
                            "Story source copy requested".into()
                        };
                    }
                }
                "showcase.dir" => {
                    self.rtl = !self.rtl;
                    self.status = format!("Direction -> {}", if self.rtl { "RTL" } else { "LTR" });
                    commands.push(HostCommand::Redraw(id));
                }
                "gallery.export" => {
                    self.set_local(id, ui, "export_open", true.into());
                    self.status = "Opened Export Dialog".into();
                }
                "gallery.export.cancel" => {
                    self.set_local(id, ui, "export_open", false.into());
                    self.status = "Export Dialog cancelled".into();
                }
                "gallery.export.confirm" => {
                    self.set_local(id, ui, "export_open", false.into());
                    self.push_toast(id, ui, "Export prepared.", Some(Duration::from_secs(5)));
                    self.status = "Export confirmed".into();
                }
                "gallery.password.submit" => {
                    let submitted = ui
                        .tree
                        .parent(source)
                        .zip(self.mounts.get(&id))
                        .and_then(|(frame, mount)| {
                            ui.tree
                                .children(frame)
                                .iter()
                                .copied()
                                .find(|&child| mount.part(child) == Some("input"))
                        })
                        .and_then(|input| ui.tree.text_edit(input))
                        .is_some_and(|editor| !editor.draft().is_empty());
                    self.status = if submitted {
                        "Password submitted"
                    } else {
                        "Enter a preview password"
                    }
                    .into();
                }
                "gallery.confirm.open" => self.set_local(id, ui, "confirm_open", true.into()),
                "gallery.confirm.cancel" => self.set_local(id, ui, "confirm_open", false.into()),
                "gallery.confirm.apply" => {
                    self.set_local(id, ui, "confirm_open", false.into());
                    self.set_local(id, ui, "workspace_notes", "".into());
                    self.status = "Review notes cleared".into();
                }
                "gallery.menu.select" => {
                    if let Some(key) = payload.as_ref().and_then(UiValue::as_u64) {
                        let selection = ui.store.path(MENU_SELECTION);
                        let _ = ui.store.set(selection, key.into());
                        self.status = format!("Menu action: {key}");
                    }
                }
                "gallery.apply" => {
                    self.status = "Applied workspace settings".into();
                    self.push_toast(id, ui, "Settings applied.", Some(Duration::from_secs(5)));
                }
                "gallery.toast.preview" => {
                    self.push_toast(
                        id,
                        ui,
                        "Preview profile verified.",
                        Some(Duration::from_secs(5)),
                    );
                }
                "gallery.motion.sample"
                | "gallery.motion.play"
                | "gallery.motion.reverse"
                | "gallery.motion.step" => {}
                PALETTE_OPEN | "showcase.chrome.palette.open" => {
                    if palette_open(&ui.store) {
                        self.dismiss_palette(id, &mut ui.store);
                        continue;
                    }
                    let opening = command_context.or_else(|| {
                        ui.tree
                            .capture_command_context(ui.root, seat, Some(source))
                            .map(Arc::new)
                    });
                    if let Some(context) = opening
                        && context.surface() == ui.root
                        && let Some(panel) = gallery_palette_panel(ui)
                        && ui
                            .tree
                            .set_next_layer_command_context(panel, Arc::clone(&context))
                    {
                        self.palette_contexts.insert(
                            id,
                            PaletteSession {
                                launch: context,
                                presented: false,
                                commands: Default::default(),
                            },
                        );
                        let open = ui.store.path(PALETTE_OPEN_PATH);
                        let _ = ui.store.set(open, UiValue::Bool(true));
                    }
                }
                "showcase.palette.dismiss" => {
                    self.dismiss_palette(id, &mut ui.store);
                }
                "showcase.palette.pick" => {
                    let opening = command_context.or_else(|| {
                        self.palette_contexts
                            .get(&id)
                            .map(|session| session.launch.clone())
                    });
                    if let Some(action) = payload
                        .as_ref()
                        .and_then(UiValue::as_u64)
                        .and_then(|id| u32::try_from(id).ok())
                        .map(ActionId)
                        && let Some(opening) = opening
                    {
                        self.pick_palette_command(id, ui, action, &opening, source_kind);
                    }
                }
                "fret-ui-app.command.execute" => {
                    if let Some(context) = ui.tree.capture_command_context(ui.root, seat, None) {
                        let action = ui.store.action_interner_mut().intern(arg);
                        let _ = ui.tree.execute_command(action, &context, None, source_kind);
                    }
                }
                EXPORT_PNG => self.status = "Export PNG requested".into(),
                EXPORT_JPEG => self.status = "Export JPEG requested".into(),
                RENAME_ROW => {
                    if let Some(key) = payload.as_ref().and_then(UiValue::as_u64) {
                        self.status = format!("Rename requested for scene object {key}");
                    }
                }
                "preview.settings.open"
                | "preview.settings.reload"
                | "preview.settings.close"
                | "preview.settings.save"
                | "preview.settings.undo" => {
                    if let Some(mount) = self
                        .mounts
                        .get(&DUAL_SURFACE)
                        .filter(|_| id == DUAL_SURFACE)
                    {
                        match name.as_str() {
                            "preview.settings.open" | "preview.settings.reload" => {
                                self.settings.open(&mut ui.store, mount)
                            }
                            "preview.settings.close" => self.settings.close(&mut ui.store, mount),
                            "preview.settings.save" => {
                                if self.settings.save(&mut ui.store, mount) {
                                    self.status = "Saved project settings".into();
                                }
                            }
                            "preview.settings.undo" => {
                                if self.settings.undo(&mut ui.store) {
                                    self.status = "Undid project settings change".into();
                                }
                            }
                            _ => unreachable!(),
                        }
                    }
                }
                "fret-ui-studio.property.reset" => {
                    self.set_local(id, ui, "studio_exposure", UiValue::F64(0.80));
                    self.status = format!("Reset {arg} -> 0.80 EV");
                }
                "fret-ui-studio.property.keyframe" => {
                    self.status = format!("Toggled keyframe on {arg}");
                }
                "fret-ui-studio.property.copy" => {
                    let copied = clipboard.set_text("camera.fret").is_ok();
                    self.status = if copied {
                        "Copied 'camera.fret' to OS clipboard".into()
                    } else {
                        "Copy requested for 'camera.fret'".into()
                    };
                }
                "fret-ui-studio.asset.choose" => {
                    self.status = format!("Asset picker clicked: {arg}");
                }
                "fret-ui-studio.tools.activate" => {
                    if let Some(tool) = payload.as_ref().and_then(UiValue::as_u64) {
                        let path = ui.store.path("gallery.active_tool");
                        let _ = ui.store.set(path, tool.into());
                        self.status = format!("Active tool -> {tool}");
                    }
                }
                "fret-ui-studio.assets.select" => {
                    if let Some(asset) = payload.as_ref().and_then(UiValue::as_u64) {
                        self.status = format!("Selected asset: {asset}");
                    }
                }
                "fret-ui-studio.dock.close" => {
                    self.status = format!("Close requested for tab: {arg} (kept open in showcase)");
                }
                "fret-ui-studio.console.clear" => {
                    let count = ui
                        .store
                        .find_path("gallery.log_count")
                        .and_then(|path| ui.store.get(path))
                        .and_then(UiValue::as_str);
                    if count != Some("000") {
                        set_list(&mut ui.store, "gallery.log", []);
                        set_str(&mut ui.store, "gallery.log_count", "000");
                        self.status = "Cleared Diagnostics log (click again to restore)".into();
                    } else {
                        set_list(&mut ui.store, "gallery.log", StoryFixture::log_rows());
                        set_str(&mut ui.store, "gallery.log_count", "003");
                        self.status = "Restored Diagnostics log".into();
                    }
                }
                other => {
                    self.status = if arg.is_empty() {
                        format!("Action: {other}")
                    } else {
                        format!("Action: {other} ({arg})")
                    };
                }
            }
        }
        if let Some(tint) = self.gallery_tints.get_mut(&id)
            && let Err(error) = tint.settle(ui, &self.mounts[&id])
        {
            self.status = error.to_string();
        }
        self.sync_shared_state(id, ui);
        commands
    }

    fn on_error(&mut self, _window: HostWindowId, error: &str) {
        #[cfg(test)]
        self.errors.push(error.to_owned());
        eprintln!("Fret gallery error: {error}");
    }
}

fn compile_app_showcase() -> Result<UiBlueprint> {
    package::compile(
        "app_showcase.fret",
        &[
            ("app_showcase.fret", APP_SHOWCASE),
            ("chrome.fret", GALLERY_CHROME),
            ("themes.fret", GALLERY_THEMES),
        ],
        &[("app", "fret-ui-app"), ("icons", "fret-ui-icons")],
        &custom_tags(),
    )
}

fn compile_studio_showcase() -> Result<UiBlueprint> {
    package::compile(
        "showcase.fret",
        &[
            ("showcase.fret", SHOWCASE),
            ("chrome.fret", GALLERY_CHROME),
            ("themes.fret", GALLERY_THEMES),
            ("outliner_row.fret", OUTLINER_ROW),
        ],
        REGISTRIES,
        &custom_tags(),
    )
}

fn build_showcases(
    theme: GalleryTheme,
    app_blueprint: UiBlueprint,
    blueprint: UiBlueprint,
) -> Result<(Box<GalleryApp>, GallerySurfaces)> {
    let tags = custom_tags();
    let mut mounts = BTreeMap::new();
    let mut surfaces = Vec::with_capacity(3);
    for (id, blueprint) in [
        (APP_SURFACE, app_blueprint),
        (STUDIO_SURFACE, blueprint.clone()),
        (DUAL_SURFACE, blueprint),
    ] {
        surfaces.push(mount_showcase(id, theme, blueprint, &tags, &mut mounts)?);
    }
    let surfaces = surfaces.try_into().expect("three showcase surfaces");
    let mut app = gallery_app(mounts, &surfaces)?;
    app.theme = theme;
    Ok((app, surfaces))
}

fn gallery_app(
    mounts: BTreeMap<SurfaceId, MountedBundle>,
    surfaces: &GallerySurfaces,
) -> Result<Box<GalleryApp>> {
    let app_mount = &mounts[&APP_SURFACE];
    let toast_viewport = app_mount
        .live_nodes()
        .find(|&node| app_mount.tag(node) == Some("toast_viewport"))
        .and_then(|node| surfaces[0].1.controls.control(node))
        .ok_or("App gallery is missing its toast viewport")?;
    Ok(Box::new(GalleryApp {
        #[cfg(feature = "hot-reload")]
        watch_enabled: false,
        #[cfg(feature = "hot-reload")]
        watch: None,
        mounts,
        palette_contexts: BTreeMap::new(),
        theme: GalleryTheme::Dark,
        density: GalleryDensity::Regular,
        text_scale_override: None,
        rtl: false,
        status: "Interactive showcase - click any control or switch view/theme/RTL".into(),
        story_sources: BTreeMap::new(),
        editors: BTreeMap::new(),
        parked_editors: BTreeMap::new(),
        last_frame_us: BTreeMap::new(),
        frame_started: BTreeMap::new(),
        telemetry: BTreeMap::new(),
        collections: GalleryCollections::default(),
        settings: SettingsForm::default(),
        toast_viewport: Some(toast_viewport),
        story_viewports: BTreeMap::new(),
        motion: BTreeMap::from([(APP_SURFACE, StoryMotion::default())]),
        gallery_tints: BTreeMap::from([
            (STUDIO_SURFACE, Default::default()),
            (DUAL_SURFACE, Default::default()),
        ]),
        inventories: BTreeMap::new(),
        date_times: BTreeMap::new(),
        story_surfaces: BTreeMap::new(),
        pending_stories: BTreeMap::new(),
        story_commands: Vec::new(),
        catalog_surface: None,
        #[cfg(feature = "backend-wgpu")]
        uploaded_gpu_rev: 0,
        #[cfg(feature = "backend-cpu")]
        uploaded_cpu_rev: 0,
        #[cfg(test)]
        errors: Vec::new(),
        #[cfg(test)]
        fail_next_story_compile: None,
        #[cfg(test)]
        mock_clipboard: None,
    }))
}

fn mount_story(
    id: SurfaceId,
    story: &stories::Story,
) -> Result<(Box<HostedSurface>, MountedBundle)> {
    mount_story_blueprint(id, story, compile_story(story)?)
}

fn mount_story_blueprint(
    id: SurfaceId,
    story: &stories::Story,
    blueprint: UiBlueprint,
) -> Result<(Box<HostedSurface>, MountedBundle)> {
    let studio_workspace = story.header.fixture == Some(StoryFixture::StudioWorkspace);
    let mut ui = story_surface(story)?;
    let viewport = fret_core::layout::ViewportMetrics::new(story.header.viewport.map(|n| n as f32));
    let mut environment = SurfaceEnvironment::new(viewport, 1.0, 1.0);
    environment.color_scheme = Some(ColorScheme::Dark);
    let input_roles = if matches!(
        story.header.id.as_str(),
        "game.hud-kit-suite" | "game.compound-tactical-overlays"
    ) {
        vec![("player_two".into(), fret_core::SeatId(1))]
    } else {
        Vec::new()
    };
    let mount = mount_gallery_blueprint(
        id,
        blueprint,
        &custom_tags(),
        "Showcase",
        &mut ui,
        MountOptions::default().with(|options| {
            options.environment = EnvironmentScope::Initial(environment);
            options.input_roles = input_roles;
        }),
    )?;
    ui.controls.attach(&mut ui.tree, &mut ui.store, &mount)?;
    if story.header.id == "studio.compound-material-workbench" {
        let mac = ui.tree.shortcut_platform() == fret_core::ShortcutPlatform::MacOs;
        for (hint, primary, name) in [
            (
                "Ctrl+K Ctrl+B",
                "Primary+K Primary+B",
                "studio.material_workbench.bake",
            ),
            (
                "Ctrl+K Ctrl+R",
                "Primary+K Primary+R",
                "studio.material_workbench.reveal",
            ),
        ] {
            let action = ui.store.action_interner_mut().intern(name);
            ui.tree
                .commands_mut()
                .register(fret_core::CommandDescriptor::new(action, name));
            // Preserve the advertised Control chord and accept Command on macOS.
            for hint in std::iter::once(hint).chain(mac.then_some(primary)) {
                let chord =
                    fret_core::KeyChord::from_hint(hint).ok_or("invalid material shortcut")?;
                let binding =
                    fret_core::KeyBinding::new(chord, action).with_allow_in_text_input(true);
                ui.tree.keymap_mut().bind(binding);
            }
        }
    }
    if studio_workspace {
        attach_outliner_rows(&mut ui, &mount)?;
    }
    Ok((ui, mount))
}

fn story_source(story: &stories::Story) -> String {
    let row_export = if story.header.fixture == Some(StoryFixture::StudioWorkspace) {
        r#"export import { GalleryOutlinerRow } from "./outliner_row.fret""#
    } else {
        ""
    };
    // The workbenches publish named aliases at the package root only.
    let (entry, module) = match story.uri.rel_path() {
        "app/export_preview.fret" => ("AppExportPreview as Story", "@fret_ui/stories"),
        "app/list_detail.fret" => ("AppListDetail as Story", "@fret_ui/stories"),
        "app/preferences_workbench.fret" => {
            ("AppPreferencesWorkbench as Story", "@fret_ui/stories")
        }
        _ => ("Story", story.uri.as_str()),
    };
    story_shell_source(
        story.host(),
        entry,
        module,
        &story.header.title,
        &story.header.id,
        story.uri.as_str(),
        story.header.viewport,
        row_export,
    )
}

#[allow(clippy::too_many_arguments)]
fn story_shell_source(
    host: StoryHost,
    entry: &str,
    module: &str,
    title: &str,
    story_id: &str,
    uri: &str,
    viewport: [u32; 2],
    row_export: &str,
) -> String {
    let content = match host {
        StoryHost::Viewport => {
            r#"col(key: "story_host_viewport", w: .fill, h: 1fr, overflow: .clip, display: inspector_tab == 1 ? .auto : .none) { Story() }"#
        }
        StoryHost::Document => {
            r#"scroll_view(key: "story_host_scroll", w: .fill, h: 1fr, axis: .y, display: inspector_tab == 1 ? .auto : .none) { Story() }"#
        }
    };
    let [vw, vh] = viewport;
    let viewport_label = format!("{vw}×{vh}");
    format!(
        r#"@fret(1)
import {{ {entry} }} from {module:?}
import {{ ShowcaseBar, current_density, current_theme }} from "./chrome.fret"
import {{ gallery_amber, gallery_blue, gallery_rose, gallery_zinc }} from "./themes.fret"
import {{ StoryCodePanel, StoryInspectorBar, StoryPerfPanel }} from "./inspector.fret"
import {{ AppTokens, ToastViewport, compact as app_compact, comfortable as app_comfortable, dark as app_dark, high_contrast as app_high_contrast, light as app_light, pine_light as app_pine, regular as app_regular }} from "@fret_ui/app"
import {{ GalleryCommandPalette }} from "@fret_ui/stories/app/_command_palette.fret"
import {{ compact as studio_compact, studio_comfortable, studio_dark, studio_high_contrast, studio_light, studio_standard, touch as studio_touch }} from "@fret_ui/studio"
{row_export}

export component Showcase() {{
    state inspector_tab: RowKey? = 1

    stack(w: 100vw, h: 100vh) @theme(apply: [
        current_theme == "light" ? app_light : current_theme == "pine" ? app_pine : current_theme == "high-contrast" ? app_high_contrast : current_theme == "zinc" ? gallery_zinc : current_theme == "blue" ? gallery_blue : current_theme == "rose" ? gallery_rose : current_theme == "amber" ? gallery_amber : app_dark,
        current_theme == "light" || current_theme == "pine" ? studio_light : current_theme == "high-contrast" ? studio_high_contrast : studio_dark,
        current_density == "compact" ? app_compact : current_density == "comfortable" || current_density == "touch" ? app_comfortable : app_regular,
        current_density == "compact" ? studio_compact : current_density == "comfortable" ? studio_comfortable : current_density == "touch" ? studio_touch : studio_standard,
    ]) {{
        col(w: 100%, h: 100%) {{
            ShowcaseBar(view: "story")
            StoryInspectorBar(
                title: {title:?},
                story_id: {story_id:?},
                viewport_label: {viewport_label:?},
                tab <=> inspector_tab,
            )
            col(key: "story_stage", w: .fill, h: 1fr, bg: $AppTokens.surface.base) {{
                {content}
                if inspector_tab == 2 {{
                    StoryCodePanel(uri: {uri:?})
                }}
                if inspector_tab == 3 {{
                    StoryPerfPanel(story_id: {story_id:?}, viewport_label: {viewport_label:?})
                }}
            }}
            col(key: "gallery_command_palette", display: .contents) {{
                GalleryCommandPalette()
            }}
        }}
        ToastViewport(pad: $AppTokens.space.lg)
    }}
}}
"#,
    )
}

fn compile_story(story: &stories::Story) -> Result<UiBlueprint> {
    story_package(story)?.compile(&custom_tags())
}

fn story_package(story: &stories::Story) -> Result<package::cache::Package> {
    let shell = story_source(story);
    package::sources(
        "story.fret",
        &[
            ("story.fret", &shell),
            ("chrome.fret", GALLERY_CHROME),
            ("themes.fret", GALLERY_THEMES),
            ("inspector.fret", GALLERY_INSPECTOR),
            ("outliner_row.fret", OUTLINER_ROW),
        ],
        REGISTRIES,
    )
}

fn story_surface(story: &stories::Story) -> Result<Box<HostedSurface>> {
    let mut store = DataStore::new();
    seed_showcase_chrome(&mut store);
    story.seed(&mut store)?;
    set_str(&mut store, code_inspector::QUERY, "");
    set_bool(&mut store, code_inspector::MODIFIED, false);
    if story.header.id == "studio.gallery" {
        store.path("studio.gallery.tint");
    }
    Ok(new_gallery_surface(store))
}

fn attach_outliner_rows(ui: &mut HostedSurface, mount: &MountedBundle) -> Result<()> {
    if let Some(control) = ui
        .tree
        .find_unique_by_key(ui.root, "outline")
        .filter(|&node| mount.tag(node) == Some("tree_view"))
        .and_then(|node| ui.controls.control(node))
    {
        let outline = ui.controls.state(control).unwrap().node();
        ui.tree
            .set_key_context(outline, Some(fret_core::ContextTag::new("Outliner".into())));
        ui.controls.set_tree_view_rows_by_key(
            &mut ui.tree,
            &mut ui.store,
            control,
            StoryFixture::outliner_rows(),
        )?;
        ui.controls.set_tree_view_skin(
            &mut ui.tree,
            &mut ui.store,
            mount,
            control,
            TreeViewSkin::new(
                Arc::clone(
                    mount
                        .module()
                        .ok_or("Outliner requires a compiled module")?,
                ),
                "GalleryOutlinerRow",
                32,
            )
            .with_overscan(2),
        )?;
        return Ok(());
    }
    let outline = ui
        .tree
        .find_unique_by_key(ui.root, "outline-inline")
        .ok_or("Studio workspace is missing its Outliner")?;
    ui.tree
        .set_key_context(outline, Some(fret_core::ContextTag::new("Outliner".into())));
    let selected = ui
        .store
        .find_path(OUTLINER_SELECTION)
        .and_then(|path| ui.store.get(path))
        .and_then(UiValue::as_list)
        .and_then(|keys| keys.last())
        .and_then(UiValue::as_u64);
    ui.tree
        .set_command_entity(outline, selected.map(UiValue::U64));
    Ok(())
}

fn mount_story_catalog(
    app: &mut GalleryApp,
    showcases: &mut GallerySurfaces,
    catalog: &StoryCatalog,
) -> Result<Vec<GallerySurface>> {
    mount_stories(
        app,
        showcases,
        catalog,
        catalog.iter().enumerate(),
        mount_story,
    )
}

fn attach_story_state(
    app: &mut GalleryApp,
    id: SurfaceId,
    story: &stories::Story,
    ui: &mut HostedSurface,
    mount: MountedBundle,
) -> Result<()> {
    if matches!(
        story.header.id.as_str(),
        "studio.gallery" | "studio.workspace"
    ) {
        app.gallery_tints.insert(id, Default::default());
    }
    if story.header.id == "game.combat-and-rpg" {
        app.inventories.insert(
            id,
            fret_game::inventory::showcase::InventoryShowcase::mount(
                &mut ui.store,
                fret_core::SeatId::PRIMARY,
            ),
        );
    }
    if story.header.id == "app.datetime" {
        app.date_times
            .insert(id, datetime::ScheduleMount::new(&mut ui.tree, &mount)?);
    }
    let action = format!("{OPEN_STORY}{}", story.header.id);
    app.story_surfaces.insert(action, id);
    if story.header.fixture == Some(StoryFixture::AppCraft) {
        app.motion.insert(id, StoryMotion::default());
    }
    if let Some(viewport) = mount
        .live_nodes()
        .find(|&node| mount.tag(node) == Some("toast_viewport"))
        .and_then(|node| ui.controls.control(node))
    {
        app.story_viewports.insert(id, viewport);
    }
    if let Some(raw) = code_highlight::load_story_source(story.uri.rel_path()) {
        app.story_sources.insert(id, raw);
        app.editors.remove(&id);
    }
    app.mounts.insert(id, mount);
    Ok(())
}

fn story_commands(catalog: &StoryCatalog) -> Vec<(String, String)> {
    catalog
        .iter()
        .map(|story| {
            (
                format!("{OPEN_STORY}{}", story.header.id),
                format!("Open story: {}", story.header.title),
            )
        })
        .collect()
}

fn register_story_commands(ui: &mut HostedSurface, commands: &[(String, String)]) {
    for (name, label) in commands {
        let action = ui.store.action_interner_mut().intern(name);
        ui.tree
            .commands_mut()
            .register(CommandDescriptor::new(action, label.as_str()));
    }
}

fn register_lazy_stories(
    app: &mut GalleryApp,
    showcases: &mut GallerySurfaces,
    catalog: &StoryCatalog,
) -> Result<Vec<GallerySurface>> {
    let commands = story_commands(catalog);
    for (_, ui) in showcases.iter_mut() {
        register_story_commands(ui, &commands);
    }
    app.story_commands = commands;
    let mut placeholders = Vec::new();
    for (index, story) in catalog.iter().enumerate() {
        let id = story_surface_id(index).ok_or("gallery story surface ID overflow")?;
        let action = format!("{OPEN_STORY}{}", story.header.id);
        app.story_surfaces.insert(action, id);
        app.pending_stories.insert(id, story.clone());
        placeholders.push((id, new_placeholder_surface(DataStore::new())));
    }
    Ok(placeholders)
}

fn mount_stories<'a>(
    app: &mut GalleryApp,
    showcases: &mut GallerySurfaces,
    catalog: &StoryCatalog,
    stories: impl Iterator<Item = (usize, &'a stories::Story)>,
    mut mount: impl FnMut(SurfaceId, &stories::Story) -> Result<(Box<HostedSurface>, MountedBundle)>,
) -> Result<Vec<GallerySurface>> {
    let mut views = Vec::new();
    for (index, story) in stories {
        let id = story_surface_id(index).ok_or("gallery story surface ID overflow")?;
        let (mut ui, mount) = mount(id, story).map_err(|error| {
            format!(
                "story `{}` ({}): {error}",
                story.header.id,
                story.uri.as_str()
            )
        })?;
        attach_story_state(app, id, story, &mut ui, mount)?;
        views.push((id, ui));
    }
    let commands = story_commands(catalog);
    app.story_commands = commands.clone();
    for (_, ui) in showcases.iter_mut().chain(&mut views) {
        register_story_commands(ui, &commands);
    }
    Ok(views)
}

fn catalog_source(catalog: &StoryCatalog) -> Result<String> {
    use std::fmt::Write;

    type StoryCategoryGroup<'a> = (
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        Vec<&'a stories::Story>,
    );
    let mut groups: [StoryCategoryGroup<'_>; 5] = [
        (
            "app",
            "App",
            "App Components",
            "Core interactive controls, forms, navigation, overlays, and collections.",
            "palette",
            Vec::new(),
        ),
        (
            "studio",
            "Studio",
            "Studio Workbench",
            "High-density inspector rows, outliners, command palettes, and asset pickers.",
            "settings",
            Vec::new(),
        ),
        (
            "game",
            "Game",
            "Game & HUD",
            "Low-latency pause menus, tactical overlays, inventory grids, and HUD chrome.",
            "sparkles",
            Vec::new(),
        ),
        (
            "hud",
            "HUD",
            "HUD Recipes",
            "Composable multi-seat modal hosts, objective trackers, and telemetry strips.",
            "terminal",
            Vec::new(),
        ),
        (
            "coexistence",
            "Integration",
            "Integration & Coexistence",
            "Cross-registry surfaces combining App, Studio, and Game domains seamlessly.",
            "layers",
            Vec::new(),
        ),
    ];
    for story in catalog.iter() {
        let idx = if story.header.id.starts_with("app.") {
            0
        } else if story.header.id.starts_with("studio.") {
            1
        } else if story.header.id.starts_with("game.") {
            2
        } else if story.header.id.starts_with("hud.") {
            3
        } else {
            4
        };
        groups[idx].5.push(story);
    }

    let total = catalog.iter().count();
    let category_summary = groups
        .iter()
        .filter(|(_, _, _, _, _, items)| !items.is_empty())
        .map(|(_, short, _, _, _, items)| format!("{short} {}", items.len()))
        .collect::<Vec<_>>()
        .join(" · ");

    let mut sidebar_items = String::new();
    let mut sections = String::new();
    for (cat_key, short, heading, description, icon_name, items) in &groups {
        if items.is_empty() {
            continue;
        }
        writeln!(
            sidebar_items,
            r#"                                    SidebarMenuItem {{
                                        SidebarMenuButton(
                                            label: {label:?},
                                            icon: $Icons.{icon_name},
                                            active: active_cat == {cat_key:?},
                                            test_id: {tid:?},
                                        ) {{
                                            on activate => set active_cat = {cat_key:?}
                                        }}
                                    }}"#,
            label = format!("{short} ({})", items.len()),
            tid = format!("sidebar-cat-{cat_key}"),
        )?;

        writeln!(
            sections,
            "                    if active_cat == \"overview\" || active_cat == \"all\" || active_cat == {cat_key:?} {{"
        )?;
        writeln!(
            sections,
            "                        col(w: 100%, gap: $AppTokens.space.md) {{"
        )?;
        writeln!(
            sections,
            "                            col(w: 100%, gap: 4dp) {{"
        )?;
        writeln!(
            sections,
            "                                row(w: 100%, align_y: .center, gap: $AppTokens.space.sm) {{"
        )?;
        writeln!(
            sections,
            "                                    text({:?}, font_size: active_cat == {:?} ? $AppTokens.font.size_2xl : $AppTokens.font.size_lg, font_weight: 700, color: $AppTokens.text.primary, role: .heading, selectable: false)",
            heading, cat_key
        )?;
        writeln!(
            sections,
            "                                    Badge(label: {:?}, tone: .Neutral)",
            format!("{} stories", items.len())
        )?;
        writeln!(sections, "                                }}")?;
        writeln!(
            sections,
            "                                text({:?}, font_size: $AppTokens.font.size_sm, color: $AppTokens.text.secondary, selectable: false)",
            description
        )?;
        writeln!(sections, "                            }}")?;
        writeln!(
            sections,
            "                            flow(w: 100%, dir: .row, wrap: true, align_y: .stretch, gap: 18dp) {{"
        )?;
        for story in items {
            let summary = if story.header.symbols.is_empty() {
                story.header.id.clone()
            } else {
                let shown: Vec<&str> = story
                    .header
                    .symbols
                    .iter()
                    .take(5)
                    .map(String::as_str)
                    .collect();
                if story.header.symbols.len() > 5 {
                    format!(
                        "{} · +{} more",
                        shown.join(" · "),
                        story.header.symbols.len() - 5
                    )
                } else {
                    shown.join(" · ")
                }
            };
            let [vw, vh] = story.header.viewport;
            let viewport_label = format!("{vw}×{vh}");
            writeln!(
                sections,
                "                                StoryCard(story_id: {:?}, category: {:?}, title: {:?}, viewport_label: {:?}, summary: {:?})",
                story.header.id, short, story.header.title, viewport_label, summary
            )?;
        }
        writeln!(sections, "                            }}")?;
        writeln!(sections, "                        }}")?;
        writeln!(sections, "                    }}")?;
    }

    let source = format!(
        r#"@fret(1)
import {{
    AppTokens,
    Badge,
    Button,
    Sidebar,
    SidebarContent,
    SidebarFooter,
    SidebarGroup,
    SidebarGroupLabel,
    SidebarHeader,
    SidebarInset,
    SidebarMenu,
    SidebarMenuButton,
    SidebarMenuItem,
    SidebarProvider,
    SidebarTrigger,
    compact as app_compact,
    comfortable as app_comfortable,
    dark as app_dark,
    high_contrast as app_high_contrast,
    light as app_light,
    pine_light as app_pine,
    regular as app_regular,
}} from "@fret_ui/app"
import {{ Icons }} from "@fret_ui/icons"
import {{ GalleryCommandPalette }} from "@fret_ui/stories/app/_command_palette.fret"
import {{ ShowcaseBar, change_view, chrome_open_palette, current_density, current_theme }} from "./chrome.fret"
import {{ gallery_amber, gallery_blue, gallery_rose, gallery_zinc }} from "./themes.fret"
import {{ OverviewBentoWall, StoryCard }} from "./overview_wall.fret"

export component CatalogShowcase() {{
    state sidebar_collapsed: Bool = false
    state active_cat: String = "overview"

    col(key: "showcase_root", w: 100vw, h: 100vh, bg: $AppTokens.surface.base, color: $AppTokens.text.primary)
        @theme(
            apply: [
                current_theme == "light" ? app_light : current_theme == "pine" ? app_pine : current_theme == "high-contrast" ? app_high_contrast : current_theme == "zinc" ? gallery_zinc : current_theme == "blue" ? gallery_blue : current_theme == "rose" ? gallery_rose : current_theme == "amber" ? gallery_amber : app_dark,
                current_density == "compact" ? app_compact : current_density == "comfortable" ? app_comfortable : app_regular,
            ],
        ) {{
        ShowcaseBar(view: "catalog")
        SidebarProvider(collapsed: sidebar_collapsed, expanded_width: 224dp, h: 1fr) {{
            Sidebar(label: "Gallery explorer", collapsible: .Icon) {{
                SidebarHeader {{
                    row(w: 100%, align_y: .center, gap: $AppTokens.space.xs) {{
                        if !sidebar_collapsed {{
                            text(
                                "Explorer",
                                w: 1fr,
                                pad_start: $AppTokens.space.xs,
                                font_size: $AppTokens.font.size_xs,
                                font_weight: 700,
                                color: $AppTokens.text.muted,
                                truncate: true,
                                selectable: false,
                            )
                        }}
                        SidebarTrigger(test_id: "gallery-sidebar-toggle") {{
                            on activate => set sidebar_collapsed = !sidebar_collapsed
                        }}
                    }}
                }}
                SidebarContent {{
                    SidebarGroup {{
                        SidebarGroupLabel(label: "Showcase")
                        SidebarMenu {{
                            SidebarMenuItem {{
                                SidebarMenuButton(
                                    label: "Bento Overview",
                                    icon: $Icons.home,
                                    active: active_cat == "overview",
                                    test_id: "sidebar-cat-overview",
                                ) {{
                                    on activate => set active_cat = "overview"
                                }}
                            }}
                            SidebarMenuItem {{
                                SidebarMenuButton(
                                    label: "All Stories ({total})",
                                    icon: $Icons.folder,
                                    active: active_cat == "all",
                                    test_id: "sidebar-cat-all",
                                ) {{
                                    on activate => set active_cat = "all"
                                }}
                            }}
                            SidebarMenuItem {{
                                SidebarMenuButton(
                                    label: "App Workbench",
                                    icon: $Icons.layers,
                                    test_id: "sidebar-jump-app",
                                ) {{
                                    on activate => emit change_view("app")
                                }}
                            }}
                            SidebarMenuItem {{
                                SidebarMenuButton(
                                    label: "Studio Workbench",
                                    icon: $Icons.sliders,
                                    test_id: "sidebar-jump-studio",
                                ) {{
                                    on activate => emit change_view("studio")
                                }}
                            }}
                            SidebarMenuItem {{
                                SidebarMenuButton(
                                    label: "Dual Coexistence",
                                    icon: $Icons.scene,
                                    test_id: "sidebar-jump-dual",
                                ) {{
                                    on activate => emit change_view("dual")
                                }}
                            }}
                        }}
                    }}
                    SidebarGroup {{
                        SidebarGroupLabel(label: "Registries")
                        SidebarMenu {{
{sidebar_items}
                        }}
                    }}
                }}
                SidebarFooter {{
                    SidebarMenu {{
                        SidebarMenuItem {{
                            SidebarMenuButton(
                                label: "Quick Jump ({PALETTE_SHORTCUT})",
                                icon: $Icons.search,
                                test_id: "sidebar-open-palette",
                            ) {{
                                on activate => emit chrome_open_palette()
                            }}
                        }}
                    }}
                }}
            }}
            SidebarInset {{
                scroll_view(key: "catalog_scroll", w: .fill, h: 1fr, axis: .y, bg: $AppTokens.surface.base) {{
                    col(w: 100%, pad_x: 32dp, pad_y: 28dp, gap: 28dp) {{
                        if active_cat == "overview" {{
                            OverviewBentoWall(
                                total_stories: "{total}",
                                category_summary: {category_summary:?},
                            )
                        }} else {{
                            row(
                                w: 100%,
                                align_y: .center,
                                gap: $AppTokens.space.md,
                                pad_bottom: $AppTokens.space.sm,
                                border_bottom: {{ width: 1px, color: $AppTokens.border.subtle }},
                            ) {{
                                Button(
                                    label: "Back to Bento Overview",
                                    size: .Sm,
                                    variant: .Outline,
                                    test_id: "cat-back-overview",
                                ) {{
                                    on activate => set active_cat = "overview"
                                }}
                                Badge(label: f"Filter: {{active_cat}}", tone: .Info)
                                text(
                                    "Click any card to open the live story preview, source, and perf HUD.",
                                    w: 1fr,
                                    font_size: $AppTokens.font.size_xs,
                                    color: $AppTokens.text.muted,
                                    truncate: true,
                                    selectable: false,
                                )
                            }}
                        }}
{sections}
                    }}
                }}
            }}
        }}
        col(key: "gallery_command_palette", display: .contents) {{
            GalleryCommandPalette()
        }}
    }}
}}
"#
    );
    Ok(source)
}

fn compile_catalog_index(catalog: &StoryCatalog) -> Result<UiBlueprint> {
    let source = catalog_source(catalog)?;
    package::compile(
        "catalog.fret",
        &[
            ("catalog.fret", &source),
            ("chrome.fret", GALLERY_CHROME),
            ("themes.fret", GALLERY_THEMES),
            ("overview_wall.fret", GALLERY_OVERVIEW_WALL),
        ],
        REGISTRIES,
        &custom_tags(),
    )
}

fn mount_catalog_index(
    app: &mut GalleryApp,
    catalog: &StoryCatalog,
    blueprint: UiBlueprint,
) -> Result<GallerySurface> {
    let mut store = DataStore::new();
    seed_showcase_chrome(&mut store);
    let mut ui = new_gallery_surface(store);
    let mount = mount_gallery_blueprint(
        CATALOG_SURFACE,
        blueprint,
        &custom_tags(),
        "CatalogShowcase",
        &mut ui,
        MountOptions::default(),
    )?;
    ui.controls.attach(&mut ui.tree, &mut ui.store, &mount)?;
    for story in catalog.iter() {
        let name = format!("{OPEN_STORY}{}", story.header.id);
        let label = format!("Open story: {}", story.header.title);
        let action = ui.store.action_interner_mut().intern(&name);
        ui.tree
            .commands_mut()
            .register(CommandDescriptor::new(action, label.as_str()));
    }
    app.mounts.insert(CATALOG_SURFACE, mount);
    app.catalog_surface = Some(CATALOG_SURFACE);
    Ok((CATALOG_SURFACE, ui))
}

struct HeadlessGallery {
    app: Box<GalleryApp>,
    text_cache: Box<TextLayoutCache>,
    frame_times: BTreeMap<SurfaceId, Instant>,
    touches: BTreeMap<SurfaceId, Vec<PointerId>>,
    text_scale: f32,
}

impl HeadlessGallery {
    fn new() -> Result<(Self, GallerySurfaces)> {
        Self::with_theme(GalleryTheme::Dark)
    }

    fn with_theme(theme: GalleryTheme) -> Result<(Self, GallerySurfaces)> {
        // Keep the headless stack gate on the full cold compile and mount path.
        #[cfg_attr(not(test), allow(unused_mut))]
        let (mut app, surfaces) =
            build_showcases(theme, compile_app_showcase()?, compile_studio_showcase()?)?;
        #[cfg(test)]
        {
            app.mock_clipboard = Some(MockClipboard::default());
        }
        let gallery = Self {
            app,
            text_cache: headless_fonts(),
            frame_times: BTreeMap::new(),
            touches: BTreeMap::new(),
            text_scale: 1.0,
        };
        Ok((gallery, surfaces))
    }

    fn settle_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
    ) -> Vec<HostCommand> {
        ui.settle_input_with_app(
            self.app.as_mut(),
            &mut ClipboardService::default(),
            (HostWindowId::PRIMARY, id),
            event,
            response,
            &mut self.text_cache,
        )
    }
}

fn headless_fonts() -> Box<TextLayoutCache> {
    Box::new(showcase_fonts(true))
}

fn render_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    ui: &HostedSurface,
    text_cache: &TextLayoutCache,
    screen: UiSurface,
    out_path: &Path,
) -> Result<(fret_wgpu::FrameStats, usize)> {
    render_draw_list_png(
        device,
        queue,
        renderer,
        ui.draw_list(),
        text_cache,
        screen,
        out_path,
    )
}

fn render_draw_list_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    draw_list: &fret_render::DrawList,
    text_cache: &TextLayoutCache,
    screen: UiSurface,
    out_path: &Path,
) -> Result<(fret_wgpu::FrameStats, usize)> {
    let (stats, missing, pixels) =
        render_draw_list_frame(device, queue, renderer, draw_list, text_cache, screen)?;
    save_png(out_path, screen, &pixels)?;
    Ok((stats, missing))
}

fn render_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    ui: &HostedSurface,
    text_cache: &TextLayoutCache,
    screen: UiSurface,
) -> Result<(fret_wgpu::FrameStats, usize, Vec<u8>)> {
    render_draw_list_frame(device, queue, renderer, ui.draw_list(), text_cache, screen)
}

fn render_draw_list_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    draw_list: &fret_render::DrawList,
    text_cache: &TextLayoutCache,
    screen: UiSurface,
) -> Result<(fret_wgpu::FrameStats, usize, Vec<u8>)> {
    let missing_glyphs = draw_list
        .glyphs()
        .iter()
        .filter(|glyph| glyph.key.glyph_id == 0)
        .count();
    let (logical_w, logical_h) = screen.logical_size();
    let scale = screen.scale_factor();
    let width = (logical_w * scale).round() as u32;
    let height = (logical_h * scale).round() as u32;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Gallery headless output"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HEADLESS_TARGET.color_format(),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let mut pass = renderer.create_pass_state();
    pass.set_glyph_display_transfer(fret_render::ColorTransfer::Srgb);
    assets::ensure_wgpu_textures_for_draw_list(device, queue, renderer, draw_list)?;
    let mut stats = renderer.prepare_with_resolver(
        &mut pass,
        queue,
        draw_list,
        HEADLESS_TARGET,
        screen,
        text_cache,
    )?;
    for _ in 0..16 {
        if stats.deferred_glyph_rasters == 0 {
            break;
        }
        stats = renderer.prepare_with_resolver(
            &mut pass,
            queue,
            draw_list,
            HEADLESS_TARGET,
            screen,
            text_cache,
        )?;
    }
    if stats.draw_calls == 0 {
        return Err("rendered zero draw calls".into());
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer.prepare_layers(
        &mut pass,
        &mut encoder,
        [width, height],
        fret_wgpu::BackdropSource::Clear(wgpu::Color::BLACK),
    )?;
    {
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer.render_screen(
            &pass,
            &mut fret_wgpu::UiRenderPass::new(&mut rpass, [width, height]),
        )?;
    }
    let stride = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Gallery readback"),
        size: u64::from(stride) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    let submission = queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::PollType::Wait {
        submission_index: submission,
        timeout: Some(std::time::Duration::from_secs(10)),
    })?;
    rx.recv_timeout(std::time::Duration::from_secs(10))??;
    let mapping = buffer.get_mapped_range(..)?;
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in mapping.chunks_exact(stride as usize) {
        pixels.extend_from_slice(&row[..(width * 4) as usize]);
    }
    drop(mapping);
    Ok((stats, missing_glyphs, pixels))
}

fn save_png(out_path: &Path, screen: UiSurface, pixels: &[u8]) -> Result<()> {
    let (w, h) = screen.logical_size();
    let width = (w * screen.scale_factor()).round() as u32;
    let height = (h * screen.scale_factor()).round() as u32;
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = fs::File::create(out_path)?;
    let mut png_encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    png_encoder.set_color(png::ColorType::Rgba);
    png_encoder.set_depth(png::BitDepth::Eight);
    let mut writer = png_encoder.write_header()?;
    writer.write_image_data(pixels)?;
    Ok(())
}

fn find_nodes_by_key(tree: &UiTree, root: fret_core::NodeId, key: &str) -> Vec<fret_core::NodeId> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if tree.key(node) == Some(key) {
            found.push(node);
        }
        let children = tree.children(node);
        for &child in children.iter().rev() {
            stack.push(child);
        }
    }
    found
}

fn find_node_by_key(
    tree: &UiTree,
    root: fret_core::NodeId,
    key: &str,
) -> Option<fret_core::NodeId> {
    find_nodes_by_key(tree, root, key).into_iter().next()
}

fn click_node(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    node: fret_core::NodeId,
    screen: UiSurface,
) -> Result<(Vec<HostCommand>, String)> {
    let (input, _) = headless_frame_input(ui.root, screen, gallery.text_scale);
    let press = PointerPhase::Down(PointerButton::Primary);
    ui.prepare_input_layout(
        id,
        &press.at(PointerId::Mouse, [0.0; 2]),
        input,
        &mut gallery.text_cache,
        gallery.app.as_mut(),
    )?;
    let rect = ui
        .tree
        .visual_bounds(node)
        .ok_or_else(|| format!("node {node:?} has no bounds"))?;
    let point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    let (_, mut commands) =
        dispatch_gallery_event(gallery, id, ui, press.at(PointerId::Mouse, point));
    let release = PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point);
    ui.prepare_input_layout(
        id,
        &release,
        input,
        &mut gallery.text_cache,
        gallery.app.as_mut(),
    )?;
    commands.extend(dispatch_gallery_event(gallery, id, ui, release).1);
    Ok((commands, gallery.app.status.clone()))
}

fn dispatch_gallery_event(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    event: InputEvent,
) -> (InputResponse, Vec<HostCommand>) {
    if gallery.app.intercept_input(id, ui, &event) {
        let mut response = InputResponse::default();
        response.consumed = true;
        return (response, Vec::new());
    }
    // Defer dismissals to the host publication pass just as native input does.
    let mut response = fret_host::driver_core::dispatch_input(
        fret_host::driver_core::InputTarget::new(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.controls,
            ui.root,
            gallery.touches.entry(id).or_default(),
        ),
        fret_host::driver_core::DriverInput::new(&event, fret_core::InputOrigin::Real),
        |_| None,
    );
    let commands = gallery.settle_input(id, ui, Some(&event), &mut response);
    (response, commands)
}

fn headless_frame_input(
    root: NodeId,
    screen: UiSurface,
    text_scale: f32,
) -> (SurfaceFrameInput, SurfaceEnvironment) {
    let viewport = fret_core::layout::ViewportMetrics::new(screen.logical_size().into());
    let scale = screen.scale_factor();
    let environment = SurfaceEnvironment::new(viewport, scale, scale).with_font_scale(text_scale);
    let input = SurfaceFrameInput::new(root, environment.viewport, scale, 0.0).for_surface(screen);
    (input, environment)
}

fn prepare_headless_frame(
    app: &mut GalleryApp,
    id: SurfaceId,
    ui: &mut HostedSurface,
    input: SurfaceFrameInput,
    mut environment: SurfaceEnvironment,
) {
    let scheme = match app.theme.system_theme() {
        Theme::Dark => ColorScheme::Dark,
        Theme::Light => ColorScheme::Light,
    };
    environment.color_scheme = Some(scheme);
    environment.high_contrast = app.theme == GalleryTheme::HighContrast;
    if let Some(scale) = app.text_scale_override {
        environment = environment.with_font_scale(scale);
    }
    ui.store
        .set_surface_environment(&ui.tree, ui.root, environment);
    ui.store.set_system_locale(
        Some(if app.rtl { "ar" } else { "en-US" }),
        if app.rtl {
            fret_core::layout::Direction::Rtl
        } else {
            fret_core::layout::Direction::Ltr
        },
    );
    app.advance_frame(id, ui, input);
    app.sync_shared_state(id, ui);
}

fn step_headless(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    screen: UiSurface,
) -> Result<()> {
    for elapsed in [Duration::ZERO, Duration::from_millis(200)] {
        advance_headless(gallery, id, ui, screen, elapsed)?;
    }
    Ok(())
}

fn settle_headless(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    screen: UiSurface,
) -> Result<()> {
    advance_headless(gallery, id, ui, screen, Duration::ZERO)?;
    for _ in 0..10 {
        advance_headless(gallery, id, ui, screen, Duration::from_millis(40))?;
    }
    advance_headless(gallery, id, ui, screen, Duration::ZERO)?;
    Ok(())
}

fn advance_headless(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    screen: UiSurface,
    elapsed: Duration,
) -> Result<()> {
    let (mut input, environment) = headless_frame_input(ui.root, screen, gallery.text_scale);
    let now = gallery.frame_times.entry(id).or_insert_with(Instant::now);
    *now += elapsed;
    let now = *now;
    input.delta_seconds = elapsed.as_secs_f32();
    // Mirror native redraw admission before publication, including one-shot input requests.
    ui.tree.admit_anim_frame_requests(ui.root);
    prepare_headless_frame(&mut gallery.app, id, ui, input, environment);
    if ui.store.has_pending_publication(&ui.tree) {
        let mut response = InputResponse::default();
        gallery.settle_input(id, ui, None, &mut response);
        if response.suppressed {
            return Err("Gallery frame failed to publish pending effects".into());
        }
    }
    gallery.app.frame_started.insert(id, Instant::now());
    let result = ui.step_with_app_at(
        id,
        input,
        now,
        &mut gallery.text_cache,
        gallery.app.as_mut(),
    )?;
    if result.repainted() {
        let _ = gallery.app.finish_presented_telemetry(id);
    }
    Ok(())
}

fn run_headless(dump_dir: Option<PathBuf>) -> Result<()> {
    let (mut gallery, mut surfaces) = HeadlessGallery::new()?;
    verify_headless(&mut gallery, &mut surfaces, dump_dir)
}

fn verify_headless(
    gallery: &mut HeadlessGallery,
    surfaces: &mut GallerySurfaces,
    dump_dir: Option<PathBuf>,
) -> Result<()> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
    if dump_dir.is_some() {
        // Offscreen single-frame captures do not present a follow-up frame to drain cold glyph uploads.
        renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::MAX);
    }
    let screen = UiSurface::Offscreen {
        width: WINDOW_SIZE[0] as f32,
        height: WINDOW_SIZE[1] as f32,
        scale_factor: 1.0,
    };
    for (id, ui) in &mut *surfaces {
        let surface_name = match *id {
            APP_SURFACE => "app",
            STUDIO_SURFACE => "studio",
            DUAL_SURFACE => "dual",
            _ => "other",
        };
        let cases = [
            ("dark", GalleryTheme::Dark, false),
            ("light", GalleryTheme::Light, false),
            ("hc", GalleryTheme::HighContrast, false),
            ("rtl", GalleryTheme::Dark, true),
        ];
        for (variant, theme, rtl) in cases {
            gallery.app.theme = theme;
            gallery.app.rtl = rtl;
            step_headless(gallery, *id, ui, screen)?;
            let root_box = find_node_by_key(&ui.tree, ui.root, "showcase_root")
                .ok_or("missing showcase-root node")?;
            let bounds = ui
                .tree
                .bounds(root_box)
                .ok_or("showcase-root has no laid-out bounds")?;
            if (bounds.width - WINDOW_SIZE[0] as f32).abs() > 1.0
                || (bounds.height - WINDOW_SIZE[1] as f32).abs() > 1.0
            {
                return Err(format!(
                    "{surface_name}-{variant} collapsed showcase-root bounds: {bounds:?}"
                )
                .into());
            }
            let missing_glyphs = ui
                .draw_list()
                .glyphs()
                .iter()
                .filter(|glyph| glyph.key.glyph_id == 0)
                .count();
            if missing_glyphs != 0 {
                return Err(format!(
                    "{surface_name}-{variant} rendered {missing_glyphs} missing glyphs"
                )
                .into());
            }
            if let Some(dir) = &dump_dir {
                let path = dir.join(format!("{surface_name}-{variant}.png"));
                let (stats, _) = render_png(
                    &device,
                    &queue,
                    &mut renderer,
                    ui,
                    gallery.text_cache.as_ref(),
                    screen,
                    &path,
                )?;
                eprintln!(
                    "dumped {} (draws={}, missing_glyphs={missing_glyphs})",
                    path.display(),
                    stats.draw_calls
                );
            } else {
                let mut pass = renderer.create_pass_state();
                let stats = renderer.prepare_with_resolver(
                    &mut pass,
                    &queue,
                    ui.draw_list(),
                    HEADLESS_TARGET,
                    screen,
                    gallery.text_cache.as_ref(),
                )?;
                if stats.draw_calls == 0 {
                    return Err(format!("surface {id:?} rendered zero draw calls").into());
                }
            }
        }
    }
    if let Some(dir) = &dump_dir {
        gallery.app.theme = GalleryTheme::Dark;
        gallery.app.rtl = false;
        gallery.text_scale = 2.0;
        for (id, ui) in &mut *surfaces {
            if *id == APP_SURFACE || *id == STUDIO_SURFACE {
                step_headless(gallery, *id, ui, screen)?;
                let name = if *id == APP_SURFACE {
                    "app-2x.png"
                } else {
                    "studio-2x.png"
                };
                render_png(
                    &device,
                    &queue,
                    &mut renderer,
                    ui,
                    &gallery.text_cache,
                    screen,
                    &dir.join(name),
                )?;
            }
        }
        gallery.text_scale = 1.0;
    }
    gallery.app.theme = GalleryTheme::Dark;
    gallery.app.rtl = false;
    let catalog = StoryCatalog::discover()?;
    let stories = mount_story_catalog(&mut gallery.app, surfaces, &catalog)?;
    let (catalog_id, mut catalog_ui) =
        mount_catalog_index(&mut gallery.app, &catalog, compile_catalog_index(&catalog)?)?;
    step_headless(gallery, catalog_id, &mut catalog_ui, screen)?;
    if let Some(directory) = &dump_dir {
        render_png(
            &device,
            &queue,
            &mut renderer,
            &catalog_ui,
            &gallery.text_cache,
            screen,
            &directory.join("catalog-dark.png"),
        )?;
    }
    for ((id, mut ui), story) in stories.into_iter().zip(catalog.iter()) {
        let [width, height] = story.header.viewport;
        let screen = UiSurface::Offscreen {
            width: width as f32,
            height: height as f32,
            scale_factor: 1.0,
        };
        step_headless(gallery, id, &mut ui, screen)?;
        if let Some(directory) = &dump_dir {
            render_png(
                &device,
                &queue,
                &mut renderer,
                &ui,
                &gallery.text_cache,
                screen,
                &directory.join(format!(
                    "story-{}.png",
                    story.uri.rel_path().replace('/', "-")
                )),
            )?;
        }
    }
    // Verify HiDPI 2x rendering on App Dark (matches macOS Retina displays).
    {
        let (id, ui) = &mut surfaces[0];
        let screen_2x = UiSurface::Offscreen {
            width: WINDOW_SIZE[0] as f32,
            height: WINDOW_SIZE[1] as f32,
            scale_factor: 2.0,
        };
        step_headless(gallery, *id, ui, screen_2x)?;
        if let Some(dir) = &dump_dir {
            let path = dir.join("app-dark-2x.png");
            let (stats, missing) = render_png(
                &device,
                &queue,
                &mut renderer,
                ui,
                &gallery.text_cache,
                screen_2x,
                &path,
            )?;
            if missing != 0 {
                return Err(format!("app-dark-2x rendered {missing} missing glyphs").into());
            }
            eprintln!("dumped {} (draws={})", path.display(), stats.draw_calls);
        }
        // Reset back to 1x for interactive checks.
        step_headless(gallery, *id, ui, screen)?;
        // 1. Open & close Export Dialog
        let trigger = verification::by_label(ui, "Export project…")?;
        click_node(gallery, *id, ui, trigger, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        if ui.tree.layers().paint_order().count() != 1 {
            return Err("App dialog-trigger did not open modal layer".into());
        }
        if let Some(dir) = &dump_dir {
            render_png(
                &device,
                &queue,
                &mut renderer,
                ui,
                &gallery.text_cache,
                screen,
                &dir.join("app-dialog-open.png"),
            )?;
        }
        let cancel = verification::descendant_with_label(
            ui,
            verification::part(ui, trigger, "content")?,
            "Cancel",
        )?;
        click_node(gallery, *id, ui, cancel, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        if ui.tree.layers().paint_order().count() != 0 {
            return Err("App dialog-cancel did not close modal layer".into());
        }
        select_page(gallery, ui, screen, "Craft")?;
        if let Some(dir) = &dump_dir {
            render_png(
                &device,
                &queue,
                &mut renderer,
                ui,
                &gallery.text_cache,
                screen,
                &dir.join("app-craft-dark.png"),
            )?;
        }
        // 2. Open & dismiss Popover
        let trigger = verification::by_label(ui, "Draft details")?;
        click_node(gallery, *id, ui, trigger, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        if ui.tree.layers().paint_order().count() != 1 {
            return Err("App popover-trigger did not open popover layer".into());
        }
        if let Some(dir) = &dump_dir {
            render_png(
                &device,
                &queue,
                &mut renderer,
                ui,
                &gallery.text_cache,
                screen,
                &dir.join("app-popover-open.png"),
            )?;
        }
        click_node(gallery, *id, ui, trigger, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        // 3. Open & dismiss Menu (verify dark shadow fix!)
        let trigger = verification::by_label(ui, "Actions")?;
        click_node(gallery, *id, ui, trigger, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        if ui.tree.layers().paint_order().count() != 1 {
            return Err("App menu-trigger did not open menu layer".into());
        }
        if let Some(dir) = &dump_dir {
            render_png(
                &device,
                &queue,
                &mut renderer,
                ui,
                &gallery.text_cache,
                screen,
                &dir.join("app-menu-open.png"),
            )?;
        }
        click_node(gallery, *id, ui, trigger, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        select_page(gallery, ui, screen, "Workspace")?;
        // 4. Open Select dropdown
        let trigger = verification::by_role_label(ui, SemanticsRole::ComboBox, "Quality")?;
        click_node(gallery, *id, ui, trigger, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        if ui.tree.layers().paint_order().count() != 1 {
            return Err("App select-trigger did not open select layer".into());
        }
        if let Some(dir) = &dump_dir {
            render_png(
                &device,
                &queue,
                &mut renderer,
                ui,
                &gallery.text_cache,
                screen,
                &dir.join("app-select-open.png"),
            )?;
        }
        dispatch_gallery_event(gallery, *id, ui, gallery_key(fret_core::KeyCode::Escape));
        step_headless(gallery, *id, ui, screen)?;
        select_page(gallery, ui, screen, "Craft")?;
        // 5. Toggle Accordion second section ("Output")
        let metadata = verification::by_label(ui, "Output")?;
        let _ = ui.tree.scroll_into_view(ui.root, metadata);
        click_node(gallery, *id, ui, metadata, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        let expanded = gallery
            .app
            .local_path(*id, ui, "expanded")
            .ok_or("missing accordion state")?;
        assert_eq!(ui.store.get(expanded), Some(&2u64.into()));
        let scroll = verification::by_role_label(
            ui,
            fret_core::semantics::SemanticsRole::ScrollView,
            "Component gallery",
        )?;
        let _ = ui.tree.set_scroll_offset(scroll, [0.0; 2]);
        verification::scroll_page(gallery, ui, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        if let Some(dir) = &dump_dir {
            for (name, theme) in [
                ("app-dark-scrolled.png", GalleryTheme::Dark),
                ("app-light-scrolled.png", GalleryTheme::Light),
            ] {
                gallery.app.theme = theme;
                step_headless(gallery, *id, ui, screen)?;
                render_png(
                    &device,
                    &queue,
                    &mut renderer,
                    ui,
                    &gallery.text_cache,
                    screen,
                    &dir.join(name),
                )?;
            }
        }
        assert!(ui.tree.set_scroll_offset(scroll, [0.0; 2]));
        gallery.app.theme = GalleryTheme::Dark;
        step_headless(gallery, *id, ui, screen)?;
        select_page(gallery, ui, screen, "Collections")?;
        if let Some(dir) = &dump_dir {
            render_png(
                &device,
                &queue,
                &mut renderer,
                ui,
                &gallery.text_cache,
                screen,
                &dir.join("app-data-dark.png"),
            )?;
        }
        select_page(gallery, ui, screen, "Workspace")?;
        verify_staples(gallery, ui, screen)?;
    }
    {
        let (id, ui) = &mut surfaces[1];
        verify_studio_asset_selection(gallery, *id, ui, screen)?;
    }
    // Verify Dual Coexistence: topbar is immediately clickable (no modal trap) AND modal opens cleanly
    {
        let (id, ui) = &mut surfaces[2];
        step_headless(gallery, *id, ui, screen)?;
        let light_btn = verification::by_label(ui, "Light")?;
        click_node(gallery, *id, ui, light_btn, screen)?;
        if gallery.app.theme != GalleryTheme::Light {
            return Err("Dual Coexistence topbar theme-light was blocked".into());
        }
        gallery.app.theme = GalleryTheme::Dark;
        step_headless(gallery, *id, ui, screen)?;
        let base_layers = ui.tree.layers().paint_order().count();
        let dialog_trigger = verification::by_label(ui, "Edit project settings")?;
        click_node(gallery, *id, ui, dialog_trigger, screen)?;
        step_headless(gallery, *id, ui, screen)?;
        if ui.tree.layers().paint_order().count() != base_layers + 1
            || verification::modal(ui).is_none()
        {
            return Err("Dual Coexistence dialog-trigger did not open modal".into());
        }
        if let Some(dir) = &dump_dir {
            render_png(
                &device,
                &queue,
                &mut renderer,
                ui,
                &gallery.text_cache,
                screen,
                &dir.join("dual-dialog-open.png"),
            )?;
        }
        verify_settings(gallery, ui, screen)?;
    }
    println!(
        "GALLERY_HEADLESS_OK (App, Studio, Dual across Dark/Light/High Contrast/RTL; overlays, staples, and Settings)"
    );
    Ok(())
}

fn verify_studio_asset_selection(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    screen: UiSurface,
) -> Result<()> {
    step_headless(gallery, id, ui, screen)?;
    let light_tile = find_nodes_by_key(&ui.tree, ui.root, "tile")
        .into_iter()
        .find(|&tile| {
            ui.tree
                .semantic_node(tile)
                .is_some_and(|node| node.label.as_deref() == Some("Key light"))
        })
        .ok_or("missing Key light tile")?;
    let path = gallery
        .app
        .local_path(id, ui, "studio_selected_asset")
        .ok_or("missing asset selection")?;
    assert_eq!(ui.store.get(path), Some(&4u64.into()));
    click_node(gallery, id, ui, light_tile, screen)?;
    step_headless(gallery, id, ui, screen)?;
    assert_eq!(ui.store.get(path), Some(&5u64.into()));
    Ok(())
}

fn capture_p88_showcase(out_dir: &Path) -> Result<()> {
    fs::create_dir_all(out_dir)?;
    let presets_dir = out_dir.join("presets");
    fs::create_dir_all(&presets_dir)?;

    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    println!("p88 capture GPU {} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
    renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::MAX);

    // 1. Capture the Playground presets (Dark + Light) at 2x Retina scale.
    let mut preset_fonts = showcase_fonts(true);
    code_highlight::capture_playground_presets(
        &device,
        &queue,
        &mut renderer,
        &mut preset_fonts,
        &presets_dir,
    )?;

    // 2. Capture Flagship Gallery Bento Overview + Sidebar + Customizer + Story Inspector.
    let (mut gallery, mut surfaces) = HeadlessGallery::new()?;
    let catalog = StoryCatalog::discover()?;
    let (catalog_id, mut catalog_ui) =
        mount_catalog_index(&mut gallery.app, &catalog, compile_catalog_index(&catalog)?)?;
    let screen = UiSurface::Offscreen {
        width: 1440.0,
        height: 900.0,
        scale_factor: 1.0,
    };
    for (suffix, theme) in [
        ("dark", GalleryTheme::Dark),
        ("light", GalleryTheme::Light),
        ("pine", GalleryTheme::Pine),
    ] {
        gallery.app.theme = theme;
        settle_headless(&mut gallery, catalog_id, &mut catalog_ui, screen)?;
        let path = out_dir.join(format!("overview-{suffix}.png"));
        let (stats, missing) = render_png(
            &device,
            &queue,
            &mut renderer,
            &catalog_ui,
            &gallery.text_cache,
            screen,
            &path,
        )?;
        println!(
            "captured {} (draws={}, missing_glyphs={missing})",
            path.display(),
            stats.draw_calls
        );
    }

    // Open Customizer Popover in Dark mode.
    gallery.app.theme = GalleryTheme::Dark;
    settle_headless(&mut gallery, catalog_id, &mut catalog_ui, screen)?;
    let customizer = verification::by_label(&catalog_ui, "Customize")?;
    click_node(
        &mut gallery,
        catalog_id,
        &mut catalog_ui,
        customizer,
        screen,
    )?;
    settle_headless(&mut gallery, catalog_id, &mut catalog_ui, screen)?;
    let path = out_dir.join("overview-customizer-open.png");
    let (stats, missing) = render_png(
        &device,
        &queue,
        &mut renderer,
        &catalog_ui,
        &gallery.text_cache,
        screen,
        &path,
    )?;
    println!(
        "captured {} (draws={}, missing_glyphs={missing})",
        path.display(),
        stats.draw_calls
    );
    dispatch_gallery_event(
        &mut gallery,
        catalog_id,
        &mut catalog_ui,
        gallery_key(fret_core::KeyCode::Escape),
    );
    settle_headless(&mut gallery, catalog_id, &mut catalog_ui, screen)?;

    // Collapse Sidebar into Icon Rail.
    let sidebar_toggle = verification::required(&catalog_ui, "sidebar_trigger")?;
    click_node(
        &mut gallery,
        catalog_id,
        &mut catalog_ui,
        sidebar_toggle,
        screen,
    )?;
    settle_headless(&mut gallery, catalog_id, &mut catalog_ui, screen)?;
    let path = out_dir.join("overview-sidebar-collapsed.png");
    let (stats, missing) = render_png(
        &device,
        &queue,
        &mut renderer,
        &catalog_ui,
        &gallery.text_cache,
        screen,
        &path,
    )?;
    println!(
        "captured {} (draws={}, missing_glyphs={missing})",
        path.display(),
        stats.draw_calls
    );

    // 3. Capture Story Inspector (Preview / Code / Perf HUD) on `app.workspace`.
    let target_story = catalog
        .iter()
        .enumerate()
        .find(|(_, story)| story.header.id == "app.workspace")
        .or_else(|| catalog.iter().enumerate().next())
        .ok_or("catalog has no stories")?;
    let mut story_views = mount_stories(
        &mut gallery.app,
        &mut surfaces,
        &catalog,
        std::iter::once(target_story),
        mount_story,
    )?;
    let (story_id, mut story_ui) = story_views.pop().ok_or("missing mounted story")?;
    gallery.app.theme = GalleryTheme::Dark;
    settle_headless(&mut gallery, story_id, &mut story_ui, screen)?;
    let path = out_dir.join("story-preview-dark.png");
    let (stats, missing) = render_png(
        &device,
        &queue,
        &mut renderer,
        &story_ui,
        &gallery.text_cache,
        screen,
        &path,
    )?;
    println!(
        "captured {} (draws={}, missing_glyphs={missing})",
        path.display(),
        stats.draw_calls
    );

    let inspector =
        verification::by_role_label(&story_ui, SemanticsRole::RadioGroup, "Story inspector")?;
    let code_tab = verification::descendant_with_label(&story_ui, inspector, "Code")?;
    click_node(&mut gallery, story_id, &mut story_ui, code_tab, screen)?;
    settle_headless(&mut gallery, story_id, &mut story_ui, screen)?;
    for (suffix, theme) in [("dark", GalleryTheme::Dark), ("light", GalleryTheme::Light)] {
        gallery.app.theme = theme;
        settle_headless(&mut gallery, story_id, &mut story_ui, screen)?;
        let path = out_dir.join(format!("story-code-{suffix}.png"));
        let (stats, missing) = render_png(
            &device,
            &queue,
            &mut renderer,
            &story_ui,
            &gallery.text_cache,
            screen,
            &path,
        )?;
        println!(
            "captured {} (draws={}, missing_glyphs={missing})",
            path.display(),
            stats.draw_calls
        );
    }

    gallery.app.theme = GalleryTheme::Dark;
    let perf_tab = verification::descendant_with_label(&story_ui, inspector, "Perf HUD")?;
    click_node(&mut gallery, story_id, &mut story_ui, perf_tab, screen)?;
    settle_headless(&mut gallery, story_id, &mut story_ui, screen)?;
    let path = out_dir.join("story-perf-hud-dark.png");
    let (stats, missing) = render_png(
        &device,
        &queue,
        &mut renderer,
        &story_ui,
        &gallery.text_cache,
        screen,
        &path,
    )?;
    println!(
        "captured {} (draws={}, missing_glyphs={missing})",
        path.display(),
        stats.draw_calls
    );
    Ok(())
}

fn capture_p88_polish(out_dir: &Path) -> Result<()> {
    fs::create_dir_all(out_dir)?;

    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    println!("p88-polish capture GPU {} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
    renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::MAX);

    let (mut gallery, mut surfaces) = HeadlessGallery::new()?;
    let catalog = StoryCatalog::discover()?;
    let (catalog_id, mut catalog_ui) =
        mount_catalog_index(&mut gallery.app, &catalog, compile_catalog_index(&catalog)?)?;
    let screen = UiSurface::Offscreen {
        width: 1440.0,
        height: 900.0,
        scale_factor: 1.0,
    };

    for (name, theme) in [
        ("overview-dark.png", GalleryTheme::Dark),
        ("overview-light.png", GalleryTheme::Light),
        ("overview-theme-blue.png", GalleryTheme::Blue),
        ("overview-theme-rose.png", GalleryTheme::Rose),
    ] {
        gallery.app.theme = theme;
        settle_headless(&mut gallery, catalog_id, &mut catalog_ui, screen)?;
        let path = out_dir.join(name);
        let (stats, missing) = render_png(
            &device,
            &queue,
            &mut renderer,
            &catalog_ui,
            &gallery.text_cache,
            screen,
            &path,
        )?;
        println!(
            "captured {} (draws={}, missing_glyphs={missing})",
            path.display(),
            stats.draw_calls
        );
        if missing != 0 {
            return Err(format!("missing {missing} glyphs in {name}").into());
        }
    }

    // Filtered App Components story list in Dark theme.
    gallery.app.theme = GalleryTheme::Dark;
    settle_headless(&mut gallery, catalog_id, &mut catalog_ui, screen)?;
    let app_cat = verification::required(&catalog_ui, "sidebar-cat-app").or_else(|_| {
        let app_count = catalog
            .iter()
            .filter(|s| s.header.id.starts_with("app."))
            .count();
        verification::by_label(&catalog_ui, &format!("App ({app_count})"))
    })?;
    click_node(&mut gallery, catalog_id, &mut catalog_ui, app_cat, screen)?;
    settle_headless(&mut gallery, catalog_id, &mut catalog_ui, screen)?;
    let path = out_dir.join("catalog-app-list-dark.png");
    let (stats, missing) = render_png(
        &device,
        &queue,
        &mut renderer,
        &catalog_ui,
        &gallery.text_cache,
        screen,
        &path,
    )?;
    println!(
        "captured {} (draws={}, missing_glyphs={missing})",
        path.display(),
        stats.draw_calls
    );
    if missing != 0 {
        return Err(format!("missing {missing} glyphs in catalog-app-list-dark.png").into());
    }

    // `game.pause-menu` scrolled down proving ZERO scrim/modal bleed over `< Overview` or top bar.
    let pause_entry = catalog
        .iter()
        .enumerate()
        .find(|(_, story)| story.header.id == "game.pause-menu")
        .ok_or("missing game.pause-menu story")?;
    let mut story_views = mount_stories(
        &mut gallery.app,
        &mut surfaces,
        &catalog,
        std::iter::once(pause_entry),
        mount_story,
    )?;
    let (pause_id, mut pause_ui) = story_views.pop().ok_or("missing pause story")?;
    gallery.app.theme = GalleryTheme::Dark;
    settle_headless(&mut gallery, pause_id, &mut pause_ui, screen)?;
    // Scroll the enclosing story stage scroll_view down so pause_host shifts up past scroll_view.top!
    let stage = find_node_by_key(&pause_ui.tree, pause_ui.root, "story_stage")
        .ok_or("missing story_stage")?;
    let scroller = pause_ui
        .tree
        .children(stage)
        .iter()
        .copied()
        .find(|&n| pause_ui.tree.scroll_limit(n)[1] > 0.0)
        .or_else(|| pause_ui.tree.children(stage).first().copied())
        .ok_or("missing story scroll_view")?;
    // Scroll down by 96dp (the story uses h: 100vh inside a scroll_view of height < 100vh).
    let max_scroll = pause_ui.tree.scroll_limit(scroller)[1];
    let target_scroll = max_scroll.clamp(0.0, 96.0);
    assert!(
        target_scroll > 20.0,
        "expected pause-menu story scroll_view to be scrollable, max_scroll={max_scroll}"
    );
    assert!(
        pause_ui
            .tree
            .set_scroll_offset(scroller, [0.0, target_scroll])
    );
    settle_headless(&mut gallery, pause_id, &mut pause_ui, screen)?;
    let path = out_dir.join("pause-menu-scrolled-clipped.png");
    let (stats, missing) = render_png(
        &device,
        &queue,
        &mut renderer,
        &pause_ui,
        &gallery.text_cache,
        screen,
        &path,
    )?;
    println!(
        "captured {} (scroll_y={target_scroll:.1}, draws={}, missing_glyphs={missing})",
        path.display(),
        stats.draw_calls
    );
    if missing != 0 {
        return Err(format!("missing {missing} glyphs in pause-menu-scrolled-clipped.png").into());
    }
    Ok(())
}

pub(super) fn run() -> Result<()> {
    let mut watch = false;
    let mut headless = false;
    let mut dump_dir = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--watch" => watch = true,
            "--headless" => headless = true,
            "--verify-pixels" => return capture::run(None),
            "--capture-dir" => {
                let path = args.next().ok_or("--capture-dir requires a path")?;
                return capture::run(Some(Path::new(&path)));
            }
            "--capture-site" => {
                let path = args.next().ok_or("--capture-site requires a path")?;
                return code_highlight::capture_site(Path::new(&path));
            }
            "--capture-p88" => {
                let path = args.next().ok_or("--capture-p88 requires a path")?;
                return capture_p88_showcase(Path::new(&path));
            }
            "--capture-p88-polish" => {
                let path = args.next().ok_or("--capture-p88-polish requires a path")?;
                return capture_p88_polish(Path::new(&path));
            }
            "--dump-dir" => {
                dump_dir = Some(PathBuf::from(
                    args.next().ok_or("--dump-dir requires a path")?,
                ));
                headless = true;
            }
            _ => {}
        }
    }
    if headless {
        run_headless(dump_dir)
    } else {
        run_native(watch)
    }
}

#[derive(Clone)]
struct CatalogBlueprints {
    index: UiBlueprint,
    stories: Vec<UiBlueprint>,
}

fn compile_catalog(catalog: &StoryCatalog) -> Result<CatalogBlueprints> {
    enum Job<'a> {
        Index,
        Story(&'a stories::Story),
    }
    let jobs: Vec<_> = std::iter::once(Job::Index)
        .chain(catalog.iter().map(Job::Story))
        .collect();
    let workers = thread::available_parallelism()
        .map_or(4, usize::from)
        .min(8);
    thread::scope(|scope| {
        let mut pending = Vec::new();
        for chunk in jobs.chunks(jobs.len().div_ceil(workers)) {
            pending.push(
                thread::Builder::new()
                    .stack_size(1024 * 1024)
                    .spawn_scoped(scope, move || {
                        chunk
                            .iter()
                            .map(|job| match job {
                                Job::Index => compile_catalog_index(catalog)
                                    .map_err(|error| format!("catalog index: {error}")),
                                Job::Story(story) => compile_story(story).map_err(|error| {
                                    format!(
                                        "story `{}` ({}) shell failed to compile: {error}",
                                        story.header.id,
                                        story.uri.as_str()
                                    )
                                }),
                            })
                            .collect::<Vec<_>>()
                    })?,
            );
        }
        // Join chunks in discovery order and report every failure, even within a chunk.
        let mut blueprints = Vec::with_capacity(jobs.len());
        let mut errors = Vec::new();
        for worker in pending {
            for result in worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            {
                match result {
                    Ok(blueprint) => blueprints.push(blueprint),
                    Err(error) => errors.push(error),
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("\n").into());
        }
        Ok(CatalogBlueprints {
            index: blueprints.remove(0),
            stories: blueprints,
        })
    })
}

fn build_app_host(headless: bool) -> Result<(AppHost, Box<GalleryApp>, usize)> {
    let catalog = StoryCatalog::discover()?;
    let (app_blueprint, studio_blueprint, lazy_index) = thread::scope(|scope| -> Result<_> {
        let studio = thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn_scoped(scope, || {
                compile_studio_showcase().map_err(|error| error.to_string())
            })?;
        let index = (!headless)
            .then(|| {
                thread::Builder::new()
                    .stack_size(1024 * 1024)
                    .spawn_scoped(scope, || {
                        compile_catalog_index(&catalog).map_err(|error| error.to_string())
                    })
            })
            .transpose()?;
        let app = compile_app_showcase()?;
        let studio = studio
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        let index = index
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .transpose()?;
        Ok((app, studio, index))
    })?;
    let (mut app, mut surfaces) =
        build_showcases(GalleryTheme::Dark, app_blueprint, studio_blueprint)?;
    let (stories, index_blueprint) = if headless {
        // Headless and full verification runs compile and mount the entire story catalog upfront.
        let blueprints = compile_catalog(&catalog)?;
        let mut shells = blueprints.stories.into_iter();
        let stories = mount_stories(
            &mut app,
            &mut surfaces,
            &catalog,
            catalog.iter().enumerate(),
            |id, story| mount_story_blueprint(id, story, shells.next().expect("compiled story")),
        )?;
        (stories, blueprints.index)
    } else {
        // Interactive GUI startup compiles only the primary showcases + catalog index and mounts
        // individual stories lazily on first navigation.
        let placeholders = register_lazy_stories(&mut app, &mut surfaces, &catalog)?;
        (
            placeholders,
            lazy_index.expect("interactive bootstrap compiles catalog index"),
        )
    };
    let (catalog_id, catalog_ui) = mount_catalog_index(&mut app, &catalog, index_blueprint)?;
    debug_assert_eq!(catalog_id, SurfaceId::ROOT);
    let [(app_id, app_ui), (studio_id, studio_ui), (dual_id, dual_ui)] = surfaces;
    assets::prepopulate_story_pngs()?;
    let initial_texture_rev = assets::current_revision();
    #[cfg(feature = "backend-wgpu")]
    {
        app.uploaded_gpu_rev = initial_texture_rev;
    }
    #[cfg(feature = "backend-cpu")]
    {
        app.uploaded_cpu_rev = initial_texture_rev;
    }
    let mut host = AppHost::new(
        HostConfig::new(
            "Fret Official Component Gallery (Overview + App + Studio + Dual)",
            WINDOW_SIZE[0],
            WINDOW_SIZE[1],
        ),
        catalog_ui,
    )
    .with_text_cache(Box::new(showcase_fonts(headless)))
    .with_textures(assets::upload_all_to_host)
    .with_tab(app_id, app_ui, KeepLifecycle::Keep)
    .with_tab(studio_id, studio_ui, KeepLifecycle::Keep)
    .with_tab(dual_id, dual_ui, KeepLifecycle::Keep);
    for (id, story) in stories {
        host = host.with_tab(id, story, KeepLifecycle::Keep);
    }
    let story_count = catalog.iter().count();
    Ok((host, app, story_count))
}

fn run_native(watch: bool) -> Result<()> {
    #[cfg(not(feature = "hot-reload"))]
    if watch {
        return Err("--watch requires the hot-reload feature".into());
    }
    let (host, app, _) = build_app_host(false)?;
    #[cfg(feature = "hot-reload")]
    let app = {
        let mut app = app;
        app.watch_enabled = watch;
        app
    };
    host.run(*app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    mod chaos;
    mod code;

    use super::*;
    use fret_core::{
        KeyChord, KeyCode, KeyStroke, PseudoState, observe::SnapshotMode,
        semantics::SemanticsFlags, text::TextContent,
    };

    const SCREEN: UiSurface = UiSurface::Offscreen {
        width: WINDOW_SIZE[0] as f32,
        height: WINDOW_SIZE[1] as f32,
        scale_factor: 1.0,
    };
    const STACK_BYTES: usize = 1024 * 1024;

    pub(super) fn headless_story(
        story_id: &str,
    ) -> Result<(HeadlessGallery, SurfaceId, Box<HostedSurface>)> {
        let (mut gallery, mut showcases) = HeadlessGallery::new()?;
        let catalog = StoryCatalog::discover()?;
        let entries = catalog
            .iter()
            .enumerate()
            .filter(|(_, story)| story.header.id == story_id);
        let mut surfaces = mount_stories(
            &mut gallery.app,
            &mut showcases,
            &catalog,
            entries,
            mount_story,
        )?;
        let (id, ui) = surfaces
            .pop()
            .ok_or_else(|| format!("missing story {story_id}"))?;
        Ok((gallery, id, ui))
    }

    #[test]
    fn compound_studio_s1_pin_and_disclosures_update_the_live_workbench() -> Result<()> {
        use fret_core::semantics::SemanticsRole;
        let (mut gallery, id, mut ui) = headless_story("studio.compound-scene-workbench")?;
        let screen = UiSurface::Offscreen {
            width: 1440.,
            height: 960.,
            scale_factor: 1.,
        };
        step_headless(&mut gallery, id, &mut ui, screen)?;
        for label in ["Pin transform", "Unpin transform"] {
            let button = verification::by_role_label(&ui, SemanticsRole::Button, label)?;
            click_node(&mut gallery, id, &mut ui, button, screen)?;
            step_headless(&mut gallery, id, &mut ui, screen)?;
            verification::text_node(&ui, "Position X")?;
        }
        for visible in [false, true] {
            let toggle =
                verification::by_role_label(&ui, SemanticsRole::Button, "Expand or collapse")?;
            click_node(&mut gallery, id, &mut ui, toggle, screen)?;
            step_headless(&mut gallery, id, &mut ui, screen)?;
            assert_eq!(verification::text_node(&ui, "Meridian").is_ok(), visible);
            verification::text_node(&ui, "Key light")?;
        }
        Ok(())
    }

    #[test]
    fn unbounded_clamp_stories_do_not_collapse_in_gallery_scroll_host() -> Result<()> {
        let screen = UiSurface::Offscreen {
            width: 1440.0,
            height: 900.0,
            scale_factor: 1.0,
        };
        let mut capture = if let Some(dir) =
            std::env::var_os("FRET_CAPTURE_UNBOUNDED_STORY_PNG_DIR")
        {
            let dir = PathBuf::from(dir);
            std::fs::create_dir_all(&dir)?;
            let instance = wgpu::Instance::default();
            let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
            let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
            let renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
            Some((dir, device, queue, renderer))
        } else {
            None
        };

        // 1. app.compound-release-console: h: clamp(820dp, 100vh, .unbounded) -> SidebarProvider >= 820dp
        {
            let (mut gallery, id, mut ui) = headless_story("app.compound-release-console")?;
            step_headless(&mut gallery, id, &mut ui, screen)?;
            let provider = verification::required(&ui, "release_console_provider")?;
            let provider_bounds = ui
                .tree
                .bounds(provider)
                .ok_or("missing release_console_provider bounds")?;
            assert!(
                provider_bounds.height >= 820.0,
                "app.compound-release-console collapsed in Gallery scroll_view: {provider_bounds:?}"
            );
            let sidebar = verification::required(&ui, "release_console_sidebar")?;
            let sidebar_bounds = ui
                .tree
                .bounds(sidebar)
                .ok_or("missing release_console_sidebar bounds")?;
            assert!(
                sidebar_bounds.height >= 800.0,
                "app.compound-release-console sidebar collapsed: {sidebar_bounds:?}"
            );
            if let Some((dir, device, queue, renderer)) = &mut capture {
                render_png(
                    device,
                    queue,
                    renderer,
                    &ui,
                    &gallery.text_cache,
                    screen,
                    &dir.join("gallery-e2-fixed.png"),
                )?;
            }
        }

        // 2. app.compound-command-and-table: h: clamp(820dp, 100vh, .unbounded)
        {
            let (mut gallery, id, mut ui) = headless_story("app.compound-command-and-table")?;
            step_headless(&mut gallery, id, &mut ui, screen)?;
            let status = verification::required(&ui, "command_table_status")?;
            let mut ancestor = status;
            let mut max_h = 0.0_f32;
            while let Some(parent) = ui.tree.parent(ancestor) {
                if let Some(bounds) = ui.tree.bounds(parent) {
                    max_h = max_h.max(bounds.height);
                }
                ancestor = parent;
            }
            assert!(
                max_h >= 820.0,
                "app.compound-command-and-table collapsed in Gallery scroll_view: max_h={max_h}"
            );
        }

        // 3. app.compound-carousel: CarouselContent(h: clamp(160dp, 11rem, .unbounded))
        {
            let (mut gallery, id, mut ui) = headless_story("app.compound-carousel")?;
            step_headless(&mut gallery, id, &mut ui, screen)?;
            let label = verification::text_node(&ui, "Vertical Carousel")?;
            let card = ui
                .tree
                .parent(label)
                .and_then(|p| ui.tree.parent(p))
                .ok_or("missing Vertical Carousel card")?;
            let card_bounds = ui.tree.bounds(card).ok_or("missing card bounds")?;
            assert!(
                card_bounds.height >= 220.0,
                "app.compound-carousel vertical viewport collapsed: {card_bounds:?}"
            );
            if let Some((dir, device, queue, renderer)) = &mut capture {
                render_png(
                    device,
                    queue,
                    renderer,
                    &ui,
                    &gallery.text_cache,
                    screen,
                    &dir.join("gallery-carousel-fixed.png"),
                )?;
            }
        }

        Ok(())
    }

    fn is_interactive_story_node(tree: &UiTree, node: NodeId) -> bool {
        let Some(sem) = tree.semantic_node(node) else {
            return false;
        };
        if sem.flags.contains(SemanticsFlags::DISABLED)
            || sem.flags.contains(SemanticsFlags::HIDDEN)
        {
            return false;
        }
        matches!(
            sem.role,
            SemanticsRole::Button
                | SemanticsRole::CheckBox
                | SemanticsRole::RadioButton
                | SemanticsRole::Switch
                | SemanticsRole::Slider
                | SemanticsRole::Tab
                | SemanticsRole::TextInput
                | SemanticsRole::MultilineTextInput
                | SemanticsRole::SearchBox
                | SemanticsRole::ComboBox
                | SemanticsRole::ListItem
                | SemanticsRole::TreeItem
                | SemanticsRole::MenuItem
                | SemanticsRole::GridCell
                | SemanticsRole::Link
                | SemanticsRole::SpinButton
        ) || sem.flags.contains(SemanticsFlags::FOCUSABLE)
    }

    fn story_effective_bounds(tree: &UiTree, story_root: NodeId) -> Option<fret_render::Rect> {
        if let Some(bounds) = tree.bounds(story_root)
            && (bounds.width > 0.0 || bounds.height > 0.0)
        {
            return Some(bounds);
        }
        // Only fall back to descendants if the root itself is a `Display::Contents` passthrough.
        let is_contents = tree
            .style(story_root)
            .is_some_and(|style| style.display == fret_core::layout::Display::Contents);
        if !is_contents {
            return tree.bounds(story_root);
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut stack = vec![story_root];
        while let Some(node) = stack.pop() {
            if node != story_root
                && let Some(b) = tree.bounds(node)
                && b.width > 0.0
                && b.height > 0.0
            {
                min_x = min_x.min(b.x);
                min_y = min_y.min(b.y);
                max_x = max_x.max(b.x + b.width);
                max_y = max_y.max(b.y + b.height);
            }
            stack.extend(tree.children(node).iter().copied());
        }
        if min_x.is_finite() {
            Some(fret_render::Rect {
                x: min_x,
                y: min_y,
                width: max_x - min_x,
                height: max_y - min_y,
            })
        } else {
            tree.bounds(story_root)
        }
    }

    fn collect_vertical_scrollers(tree: &UiTree, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if tree.eligibility(node).is_painted()
                && tree.scroll_limit(node)[1] > 2.0
                && tree
                    .visual_bounds(node)
                    .is_some_and(|b| b.width >= 20.0 && b.height >= 20.0)
            {
                out.push(node);
            }
            stack.extend(tree.children(node).iter().copied());
        }
        out
    }

    fn wheel_point_for_scroller(tree: &UiTree, scroller: NodeId) -> Option<[f32; 2]> {
        let bounds = tree.visual_bounds(scroller)?;
        Some([
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ])
    }

    fn pump_wheel_step(
        gallery: &mut HeadlessGallery,
        id: SurfaceId,
        ui: &mut HostedSurface,
        screen: UiSurface,
        point: [f32; 2],
        delta_y: f32,
    ) -> Result<()> {
        let event =
            PointerPhase::Wheel([0.0, delta_y], Default::default()).at(PointerId::Mouse, point);
        let _ = dispatch_gallery_event(gallery, id, ui, event);
        advance_headless(gallery, id, ui, screen, Duration::from_millis(16))?;
        Ok(())
    }

    fn rect_intersection(a: fret_render::Rect, b: fret_render::Rect) -> Option<fret_render::Rect> {
        a.intersection(b)
            .filter(|r| r.width > 0.0 && r.height > 0.0)
    }

    fn style_has_visible_border(style: &fret_core::tree::NodeStyle) -> bool {
        let has_width = style.border_width > 0.0
            || style
                .border_width_overrides
                .into_iter()
                .flatten()
                .any(|w| w > 0.0)
            || style
                .border_inline_widths
                .into_iter()
                .flatten()
                .any(|w| w > 0.0)
            || style
                .paint_border
                .is_some_and(|b| b.sanitized().0.into_iter().any(|w| w > 0.0));
        if !has_width {
            return false;
        }
        style.border_color.a > 0.0
            || style
                .border_color_overrides
                .into_iter()
                .flatten()
                .any(|c| c.a > 0.0)
            || style
                .border_inline_colors
                .into_iter()
                .flatten()
                .any(|c| c.a > 0.0)
            || style.decoration.as_ref().is_some_and(|d| {
                d.border_gradient.is_some()
                    || d.border_colors.is_some_and(|bc| {
                        [bc.left, bc.right, bc.top, bc.bottom]
                            .into_iter()
                            .any(|c| c.a > 0.0)
                    })
            })
    }

    fn node_emits_visual_paint(
        tree: &UiTree,
        node: NodeId,
        style: &fret_core::tree::NodeStyle,
    ) -> bool {
        use fret_core::NodeKind;
        let box_paint = style.background.a > 0.0
            || style_has_visible_border(style)
            || style.backdrop_blur > 0.0
            || style.drop_shadow.is_some_and(|s| s.color.a > 0.0)
            || style.decoration.as_ref().is_some_and(|d| {
                d.gradient.is_some()
                    || (d.ring_width > 0.0 && d.ring_color.a > 0.0)
                    || d.shadows.iter().any(|s| s.color().a > 0.0)
            });
        if box_paint {
            return true;
        }
        match tree.kind(node) {
            Some(NodeKind::Box) | None => false,
            Some(NodeKind::Text(_) | NodeKind::RichText(_)) => {
                tree.text_content(node)
                    .is_some_and(|content| !content.as_str().trim().is_empty())
                    && tree.node_foreground(node).a > 0.0
            }
            Some(NodeKind::Icon(icon)) => {
                !icon.paths().is_empty() && tree.node_foreground(node).a > 0.0
            }
            Some(NodeKind::Sprite { .. }) => style.tint.a > 0.0,
            Some(NodeKind::Viewport { .. } | NodeKind::RenderSlot { .. }) => true,
            Some(NodeKind::Custom { vertex_count, .. }) => *vertex_count > 0,
        }
    }

    #[derive(Debug)]
    #[allow(dead_code)]
    struct StoryControlIssue {
        key: Option<String>,
        semantics: Option<(SemanticsRole, Option<String>)>,
        rect: Option<fret_render::Rect>,
    }

    struct StoryVisualAudit {
        visual_nodes_in_host: usize,
        interactive_nodes: usize,
        interactive_visible_in_host: usize,
        zero_rect_interactive: Vec<StoryControlIssue>,
        clipped_viewport_controls: Vec<StoryControlIssue>,
        bottommost_descendant_visual: Option<(Option<String>, fret_render::Rect)>,
        bottommost_any_visual: Option<(Option<String>, fret_render::Rect)>,
    }

    fn audit_story_visual_subtree(
        tree: &UiTree,
        story_root: NodeId,
        host_clip: fret_render::Rect,
        check_viewport_bottom_controls: bool,
    ) -> StoryVisualAudit {
        const EMPTY_RECT: fret_render::Rect = fret_render::Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        let host_bottom = host_clip.y + host_clip.height;
        let mut audit = StoryVisualAudit {
            visual_nodes_in_host: 0,
            interactive_nodes: 0,
            interactive_visible_in_host: 0,
            zero_rect_interactive: Vec::new(),
            clipped_viewport_controls: Vec::new(),
            bottommost_descendant_visual: None,
            bottommost_any_visual: None,
        };
        let mut stack: Vec<(NodeId, f32, Option<fret_render::Rect>, bool)> =
            vec![(story_root, 1.0, None, false)];
        while let Some((node, parent_opacity, parent_inner_clip, parent_in_vscroll)) = stack.pop() {
            if !tree.eligibility(node).is_painted() {
                continue;
            }
            let Some(style) = tree.style(node) else {
                continue;
            };
            let opacity = parent_opacity * style.opacity;
            if opacity <= 0.0 {
                continue;
            }
            let is_layer = node != story_root && tree.layers().is_layer_root(node);
            let inner_clip = if is_layer { None } else { parent_inner_clip };
            let in_vscroll = if is_layer { false } else { parent_in_vscroll };

            let vis = tree
                .visual_bounds(node)
                .filter(|r| r.width > 0.0 && r.height > 0.0);
            let inner_vis =
                vis.and_then(|r| inner_clip.map_or(Some(r), |clip| rect_intersection(r, clip)));
            let host_vis = inner_vis.and_then(|r| rect_intersection(r, host_clip));

            if node_emits_visual_paint(tree, node, &style) {
                if host_vis.is_some() {
                    audit.visual_nodes_in_host += 1;
                }
                if let Some(story_rect) = inner_vis {
                    let bottom = story_rect.y + story_rect.height;
                    let update_bottommost =
                        |slot: &mut Option<(Option<String>, fret_render::Rect)>| {
                            let current = slot
                                .as_ref()
                                .map_or(f32::NEG_INFINITY, |(_, r)| r.y + r.height);
                            if bottom > current {
                                *slot = Some((tree.key(node).map(str::to_owned), story_rect));
                            }
                        };
                    update_bottommost(&mut audit.bottommost_any_visual);
                    if node != story_root {
                        update_bottommost(&mut audit.bottommost_descendant_visual);
                    }
                }
            }

            let is_interactive = is_interactive_story_node(tree, node);
            let is_status = tree.semantic_node(node).is_some_and(|s| {
                s.role == SemanticsRole::Status && !s.flags.contains(SemanticsFlags::HIDDEN)
            });
            if is_interactive {
                audit.interactive_nodes += 1;
                let bounds = tree.bounds(node);
                let has_layout = bounds.is_some_and(|b| b.width > 0.0 && b.height > 0.0);
                if !has_layout {
                    audit.zero_rect_interactive.push(StoryControlIssue {
                        key: tree.key(node).map(str::to_owned),
                        semantics: tree
                            .semantic_node(node)
                            .map(|s| (s.role, s.label.map(|l| l.to_string()))),
                        rect: bounds,
                    });
                }
                if host_vis.is_some() {
                    audit.interactive_visible_in_host += 1;
                }
            }

            if check_viewport_bottom_controls
                && !in_vscroll
                && (is_interactive || is_status)
                && let Some(story_rect) = inner_vis
                && (host_vis.is_none() || story_rect.y + story_rect.height > host_bottom + 1.5)
            {
                audit.clipped_viewport_controls.push(StoryControlIssue {
                    key: tree.key(node).map(str::to_owned),
                    semantics: tree
                        .semantic_node(node)
                        .map(|s| (s.role, s.label.map(|l| l.to_string()))),
                    rect: Some(story_rect),
                });
            }

            let child_in_vscroll = in_vscroll || tree.scroll_limit(node)[1] > 1.0;
            let child_inner_clip = if tree.node_clips_children(node) {
                match (inner_clip, vis) {
                    (Some(c), Some(b)) => Some(rect_intersection(c, b).unwrap_or(EMPTY_RECT)),
                    (None, Some(b)) => Some(b),
                    (_, None) => Some(EMPTY_RECT),
                }
            } else {
                inner_clip
            };
            for &child in tree.children(node) {
                stack.push((child, opacity, child_inner_clip, child_in_vscroll));
            }
        }
        audit
    }

    fn assert_story_host_invariants(
        story_id: &str,
        host: StoryHost,
        story_viewport: [u32; 2],
        gallery: &mut HeadlessGallery,
        id: SurfaceId,
        ui: &mut HostedSurface,
        screen: UiSurface,
    ) -> Result<()> {
        let screen_h = match screen {
            UiSurface::Offscreen { height, .. } => height,
            _ => WINDOW_SIZE[1] as f32,
        };

        // (a) Mounted story root exists and has non-collapsed layout bounds.
        let stage = verification::required(ui, "story_stage")?;
        let stage_bounds = ui
            .tree
            .bounds(stage)
            .ok_or_else(|| format!("{story_id}: missing story_stage bounds"))?;
        assert!(
            stage_bounds.width > 0.0 && stage_bounds.height >= screen_h * 0.5,
            "{story_id}: story_stage collapsed: {stage_bounds:?}"
        );

        let host_key = match host {
            StoryHost::Document => "story_host_scroll",
            StoryHost::Viewport => "story_host_viewport",
        };
        let host_node = verification::required(ui, host_key)?;
        let host_bounds = ui
            .tree
            .bounds(host_node)
            .ok_or_else(|| format!("{story_id}: missing {host_key} bounds"))?;
        if host_bounds.width <= 0.0 || host_bounds.height < screen_h * 0.5 {
            return Err(format!(
                "{story_id}: host container {host_key} collapsed: {host_bounds:?}"
            )
            .into());
        }
        let host_clip = rect_intersection(host_bounds, stage_bounds).ok_or_else(|| {
            format!(
                "{story_id}: host container {host_key} ({host_bounds:?}) does not intersect stage ({stage_bounds:?})"
            )
        })?;
        if host == StoryHost::Viewport && ui.tree.scroll_limit(host_node)[1] > 0.5 {
            return Err(format!(
                "{story_id}: Viewport host unexpectedly became scrollable (limit_y={})",
                ui.tree.scroll_limit(host_node)[1]
            )
            .into());
        }

        let story_root = *ui
            .tree
            .children(host_node)
            .first()
            .ok_or_else(|| format!("{story_id}: host {host_key} has no mounted Story root"))?;
        let story_bounds = story_effective_bounds(&ui.tree, story_root)
            .ok_or_else(|| format!("{story_id}: missing mounted Story root bounds"))?;

        let min_expected_h = (screen_h * 0.35)
            .min(story_viewport[1] as f32 * 0.5)
            .max(120.0);
        let min_expected_w = (host_bounds.width * 0.25)
            .min(story_viewport[0] as f32 * 0.5)
            .max(120.0);
        if story_bounds.width < min_expected_w || story_bounds.height < min_expected_h {
            return Err(format!(
                "{story_id}: Story root collapsed in real Gallery {host:?} host: bounds={story_bounds:?} \
                 (min_w={min_expected_w:.1}, min_h={min_expected_h:.1}, stage={stage_bounds:?})"
            )
            .into());
        }

        // Viewport stories must fit within the host viewport without overflowing the clipped bottom edge.
        if host == StoryHost::Viewport {
            let story_bottom = story_bounds.y + story_bounds.height;
            let host_bottom = host_bounds.y + host_bounds.height;
            if story_bottom > host_bottom + 1.0 {
                return Err(format!(
                    "{story_id}: Viewport story overflows host bottom edge \
                     (story_bottom={story_bottom:.1} > host_bottom={host_bottom:.1}; \
                     story={story_bounds:?}, host={host_bounds:?})"
                )
                .into());
            }
        }

        // (b) Story subtree emits real visual paint intersecting the host clip and interactive/status
        // targets have real non-zero rects inside the host clip.
        if ui.draw_list().commands().is_empty() {
            return Err(format!("{story_id}: rendered empty draw list").into());
        }
        let audit = audit_story_visual_subtree(
            &ui.tree,
            story_root,
            host_clip,
            host == StoryHost::Viewport,
        );
        if audit.visual_nodes_in_host == 0 {
            return Err(format!(
                "{story_id}: Story subtree has zero visually-emitting nodes intersecting host clip ({host_clip:?})"
            )
            .into());
        }
        if !audit.zero_rect_interactive.is_empty() {
            return Err(format!(
                "{story_id}: painted interactive targets have collapsed zero layout rects: {:?}",
                audit.zero_rect_interactive
            )
            .into());
        }
        if audit.interactive_nodes > 0 && audit.interactive_visible_in_host == 0 {
            return Err(format!(
                "{story_id}: none of {} painted interactive targets intersects host clip ({host_clip:?})",
                audit.interactive_nodes
            )
            .into());
        }
        if !audit.clipped_viewport_controls.is_empty() {
            return Err(format!(
                "{story_id}: Viewport story has bottom/non-scrolled interactive or status nodes clipped outside host ({host_clip:?}): {:?}",
                audit.clipped_viewport_controls
            )
            .into());
        }

        // (c) Real pointer wheel scroll reachability without getting stuck in an `overscroll: .contain` trap.
        let scrollers = collect_vertical_scrollers(&ui.tree, host_node);
        let primary_scroller = match host {
            StoryHost::Document if ui.tree.scroll_limit(host_node)[1] > 2.0 => Some(host_node),
            StoryHost::Document => None,
            StoryHost::Viewport => scrollers
                .iter()
                .copied()
                .filter(|&n| {
                    ui.tree
                        .visual_bounds(n)
                        .is_some_and(|b| b.width >= 160.0 && b.height >= 120.0)
                })
                .max_by(|&a, &b| {
                    let area = |n| ui.tree.visual_bounds(n).map_or(0.0, |r| r.width * r.height);
                    area(a).total_cmp(&area(b))
                }),
        };

        if let Some(target) = primary_scroller {
            let target_limit = ui.tree.scroll_limit(target)[1];
            let initial_y = ui.tree.scroll_offset(target)[1];
            let wheel_point = wheel_point_for_scroller(&ui.tree, target)
                .ok_or_else(|| format!("{story_id}: missing visual bounds for primary scroller"))?;
            let mut stalled_steps = 0usize;
            for _ in 0..32 {
                let cur_target_y = ui.tree.scroll_offset(target)[1];
                let cur_limit = ui.tree.scroll_limit(target)[1];
                if cur_target_y >= cur_limit - 2.0 {
                    break;
                }
                let before_all: Vec<(NodeId, f32)> = scrollers
                    .iter()
                    .copied()
                    .map(|n| (n, ui.tree.scroll_offset(n)[1]))
                    .collect();
                pump_wheel_step(gallery, id, ui, screen, wheel_point, 420.0)?;
                let any_advanced = before_all
                    .iter()
                    .any(|&(n, prev)| ui.tree.scroll_offset(n)[1] > prev + 0.5);
                if any_advanced {
                    stalled_steps = 0;
                } else {
                    stalled_steps += 1;
                    if stalled_steps >= 3 {
                        break;
                    }
                }
            }
            advance_headless(gallery, id, ui, screen, Duration::from_millis(160))?;

            let final_y = ui.tree.scroll_offset(target)[1];
            let final_limit = ui.tree.scroll_limit(target)[1];
            if final_y <= initial_y + 0.5 {
                let inner_details: Vec<_> = scrollers
                    .iter()
                    .copied()
                    .map(|n| {
                        (
                            ui.tree.key(n),
                            ui.tree.scroll_offset(n)[1],
                            ui.tree.scroll_limit(n)[1],
                            ui.tree.style(n).map(|s| s.overscroll_behavior),
                        )
                    })
                    .collect();
                return Err(format!(
                    "{story_id} ({host:?}): wheel scroll at {wheel_point:?} did not advance primary scroller \
                     (before={initial_y:.1}, after={final_y:.1}, limit={target_limit:.1}); scrollers={inner_details:?}"
                )
                .into());
            }
            if final_y < final_limit - 2.0 {
                let inner_details: Vec<_> = scrollers
                    .iter()
                    .copied()
                    .map(|n| {
                        (
                            ui.tree.key(n),
                            ui.tree.scroll_offset(n)[1],
                            ui.tree.scroll_limit(n)[1],
                            ui.tree.style(n).map(|s| s.overscroll_behavior),
                        )
                    })
                    .collect();
                return Err(format!(
                    "{story_id} ({host:?}): wheel scroll at {wheel_point:?} got trapped before reaching bottom \
                     (offset={final_y:.1}, limit={final_limit:.1}); scrollers={inner_details:?}"
                )
                .into());
            }
        }

        // (d) Document stories: the bottommost visible painted content must be reachable inside
        // `host_clip` — either already completely visible before scrolling (short stories whose
        // root pads to `min-height: 100vh`), or intersecting `host_clip` after scrolling to bottom.
        if host == StoryHost::Document {
            let host_bottom = host_clip.y + host_clip.height;
            let is_bottom_reachable = |rect: fret_render::Rect| {
                rect_intersection(rect, host_clip).is_some()
                    && rect.y + rect.height <= host_bottom + 2.0
            };
            let initial_bottom = audit
                .bottommost_descendant_visual
                .as_ref()
                .or(audit.bottommost_any_visual.as_ref());
            let initial_reachable = initial_bottom.is_some_and(|(_, r)| is_bottom_reachable(*r));
            if !initial_reachable {
                let post_scroll =
                    audit_story_visual_subtree(&ui.tree, story_root, host_clip, false);
                let (bottom_key, bottom_rect) = post_scroll
                    .bottommost_descendant_visual
                    .or(post_scroll.bottommost_any_visual)
                    .ok_or_else(|| {
                        format!(
                            "{story_id}: Document story has no visible painted content after scroll"
                        )
                    })?;
                if !is_bottom_reachable(bottom_rect) {
                    return Err(format!(
                        "{story_id}: Document story bottommost visible painted content ({bottom_key:?}, {bottom_rect:?}) \
                         is not reachable inside host clip ({host_clip:?}) after scrolling to bottom"
                    )
                    .into());
                }
            }
        }

        Ok(())
    }

    #[test]
    fn all_catalog_stories_render_uncollapsed_and_reachable_in_real_gallery_host() -> Result<()> {
        let catalog = StoryCatalog::discover()?;
        let blueprints = compile_catalog(&catalog)?;
        let (mut gallery, mut showcases) = HeadlessGallery::new()?;
        let mut shells = blueprints.stories.into_iter();
        let stories_meta: Vec<_> = catalog.iter().cloned().collect();
        let mounted = mount_stories(
            &mut gallery.app,
            &mut showcases,
            &catalog,
            catalog.iter().enumerate(),
            |id, story| mount_story_blueprint(id, story, shells.next().expect("compiled story")),
        )?;
        assert_eq!(mounted.len(), stories_meta.len());
        assert!(
            stories_meta.len() >= 40,
            "expected full story catalog, found {}",
            stories_meta.len()
        );

        let mut failures = Vec::new();
        for (story, (id, mut ui)) in stories_meta.into_iter().zip(mounted) {
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            if let Err(err) = assert_story_host_invariants(
                &story.header.id,
                story.host(),
                story.header.viewport,
                &mut gallery,
                id,
                &mut ui,
                SCREEN,
            ) {
                failures.push(err.to_string());
            }
        }
        assert!(
            failures.is_empty(),
            "Gallery real-host oracle failures ({}):\n{}",
            failures.len(),
            failures.join("\n")
        );
        Ok(())
    }

    #[test]
    fn collapsed_story_is_caught_by_gallery_host_oracle() -> Result<()> {
        let (mut gallery, _) = HeadlessGallery::new()?;
        let cases = [
            (
                "synthetic.collapsed-zero",
                StoryHost::Document,
                "collapsed",
                r#"@fret(1)
export component Story() {
    col(key: "collapsed_zero", w: 100%, h: 0dp) {}
}
"#,
            ),
            (
                "synthetic.collapsed-tiny",
                StoryHost::Viewport,
                "collapsed",
                r#"@fret(1)
export component Story() {
    col(key: "collapsed_tiny", w: 100%, h: 12dp) {
        text("tiny")
    }
}
"#,
            ),
            (
                "synthetic.nested-contain-trap",
                StoryHost::Document,
                "trapped",
                r#"@fret(1)
export component Story() {
    col(key: "trap_root", w: 100%, h: 1200dp) {
        scroll_view(key: "inner_trap", w: 100%, h: 100%, axis: .y, overscroll: .contain) {
            col(w: 100%, h: 1600dp) {
                text("Top content")
            }
        }
    }
}
"#,
            ),
            (
                "synthetic.empty-unstyled",
                StoryHost::Document,
                "zero visually-emitting",
                r#"@fret(1)
export component Story() {
    col(key: "empty_unstyled", w: 100%, h: 600dp) {}
}
"#,
            ),
            (
                "synthetic.viewport-100vh-overflow",
                StoryHost::Viewport,
                "overflows host bottom",
                r#"@fret(1)
export component Story() {
    col(key: "viewport_overflow", w: 100%, h: 100vh, bg: #20242c) {
        col(w: 100%, h: 1fr) {
            text("Main content", color: #ffffff)
        }
        row(key: "bottom_status", w: 100%, h: 26dp, bg: #141820) {
            text("Ready", role: .status, color: #ffffff)
        }
    }
}
"#,
            ),
            (
                "synthetic.viewport-clipped-status",
                StoryHost::Viewport,
                "clipped outside host",
                r#"@fret(1)
export component Story() {
    col(key: "viewport_fit", w: 100%, h: 100%, bg: #20242c) {
        col(w: 100%, h: 1200dp) {
            text("Oversized body", color: #ffffff)
        }
        row(key: "clipped_status", w: 100%, h: 26dp, bg: #141820) {
            text("Ready", role: .status, color: #ffffff)
        }
    }
}
"#,
            ),
            (
                "synthetic.clipped-outside-host",
                StoryHost::Viewport,
                "zero visually-emitting",
                r#"@fret(1)
export component Story() {
    stack(key: "clipped_root", w: 100%, h: 100%) {
        frame(anchor: .top_start, offset_block: 2000dp, w: 160dp, h: 48dp, bg: #e05252) {
            text("Offscreen content", color: #ffffff)
        }
    }
}
"#,
            ),
        ];

        let compiled: Vec<_> = thread::scope(|scope| -> Result<Vec<UiBlueprint>> {
            let mut handles = Vec::with_capacity(cases.len());
            for &(story_id, host, _, story_body) in &cases {
                handles.push(
                    thread::Builder::new()
                        .stack_size(STACK_BYTES)
                        .spawn_scoped(
                            scope,
                            move || -> std::result::Result<UiBlueprint, String> {
                                let shell = story_shell_source(
                                    host,
                                    "Story",
                                    "./synthetic_story.fret",
                                    "Synthetic gallery oracle fixture",
                                    story_id,
                                    "synthetic/fixture.fret",
                                    [960, 640],
                                    "",
                                );
                                package::compile(
                                    "story.fret",
                                    &[
                                        ("story.fret", &shell),
                                        ("synthetic_story.fret", story_body),
                                        ("chrome.fret", GALLERY_CHROME),
                                        ("themes.fret", GALLERY_THEMES),
                                        ("inspector.fret", GALLERY_INSPECTOR),
                                        ("outliner_row.fret", OUTLINER_ROW),
                                    ],
                                    REGISTRIES,
                                    &custom_tags(),
                                )
                                .map_err(|err| format!("{story_id}: {err}"))
                            },
                        )?,
                );
            }
            let mut blueprints = Vec::with_capacity(handles.len());
            for handle in handles {
                let blueprint = handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
                blueprints.push(blueprint);
            }
            Ok(blueprints)
        })?;

        for (idx, ((story_id, host, expected_err, _), blueprint)) in
            cases.into_iter().zip(compiled).enumerate()
        {
            let id = story_surface_id(100 + idx).ok_or("missing synthetic surface id")?;
            let mut store = DataStore::new();
            seed_showcase_chrome(&mut store);
            set_str(&mut store, code_inspector::QUERY, "");
            set_bool(&mut store, code_inspector::MODIFIED, false);
            let mut ui = new_gallery_surface(store);
            let mount = mount_gallery_blueprint(
                id,
                blueprint,
                &custom_tags(),
                "Showcase",
                &mut ui,
                MountOptions::default(),
            )?;
            ui.controls.attach(&mut ui.tree, &mut ui.store, &mount)?;
            gallery.app.mounts.insert(id, mount);
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;

            let err = assert_story_host_invariants(
                story_id,
                host,
                [960, 640],
                &mut gallery,
                id,
                &mut ui,
                SCREEN,
            )
            .expect_err("gallery host oracle must reject broken synthetic story");
            let msg = err.to_string();
            assert!(
                msg.contains(expected_err)
                    || (expected_err == "trapped" && msg.contains("did not advance")),
                "expected {expected_err:?} diagnostic for {story_id}, got: {msg}"
            );
        }
        Ok(())
    }

    #[test]
    fn compound_s2_refreshes_inline_assets_without_a_tree_pool() -> Result<()> {
        let (mut gallery, id, mut ui) = headless_story("studio.compound-material-workbench")?;
        let screen = UiSurface::Offscreen {
            width: 1440.,
            height: 960.,
            scale_factor: 1.,
        };
        step_headless(&mut gallery, id, &mut ui, screen)?;
        let list = verification::required(&ui, "studio_asset_picker_list")?;
        let option = verification::descendant_with_label(&ui, list, "Celadon")?;
        click_node(&mut gallery, id, &mut ui, option, screen)?;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        let selected = gallery
            .app
            .local_path(id, &ui, "selected")
            .ok_or("missing selection")?;
        assert_eq!(ui.store.get(selected).and_then(UiValue::as_u64), Some(1));
        let open = gallery
            .app
            .local_path(id, &ui, "assets")
            .ok_or("missing picker state")?;
        assert_eq!(ui.store.get(open).and_then(UiValue::as_bool), Some(false));
        let prefix = ui
            .store
            .find_path("studio.material_workbench.chord")
            .ok_or("missing prefix")?;
        let search = verification::required(&ui, "studio_command_palette_search")?;
        assert!(ui.tree.set_focus_in(ui.root, search));
        let modifiers = ui.tree.shortcut_platform().primary_modifiers();
        let stroke = |key: &str, gallery: &mut HeadlessGallery, ui: &mut HostedSurface| {
            let stroke = KeyStroke::logical(KeyCode::Character(key.into()), modifiers);
            dispatch_gallery_event(
                gallery,
                id,
                ui,
                InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false,
                },
            );
            dispatch_gallery_event(gallery, id, ui, InputEvent::KeyUp { stroke });
        };
        for terminal in [Some("b"), Some("x"), None] {
            stroke("k", &mut gallery, &mut ui);
            step_headless(&mut gallery, id, &mut ui, screen)?;
            assert!(
                ui.store
                    .get(prefix)
                    .and_then(UiValue::as_str)
                    .is_some_and(|v| v.ends_with('K')),
                "{terminal:?} {:?} pending={}",
                ui.store.get(prefix),
                ui.tree.pending_key_chords().count()
            );
            if let Some(key) = terminal {
                stroke(key, &mut gallery, &mut ui);
            } else {
                let _ = ui.tree.advance_keymap_clock(std::time::Duration::MAX);
            }
            step_headless(&mut gallery, id, &mut ui, screen)?;
            assert_eq!(ui.store.get(prefix).and_then(UiValue::as_str), Some(""));
        }
        Ok(())
    }

    #[test]
    fn combat_story_routes_pickup_and_cancel_through_the_gallery() -> Result<()> {
        let (mut gallery, id, mut ui) = headless_story("game.combat-and-rpg")?;
        let screen = UiSurface::Offscreen {
            width: 912.0,
            height: 860.0,
            scale_factor: 1.0,
        };
        step_headless(&mut gallery, id, &mut ui, screen)?;
        let blade = verification::by_role_label(
            &ui,
            fret_core::semantics::SemanticsRole::GridCell,
            "Relay blade, row 1 column 5",
        )?;
        click_node(&mut gallery, id, &mut ui, blade, screen)?;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert!(gallery.app.inventories[&id].grid().preview().is_some());
        dispatch_gallery_event(&mut gallery, id, &mut ui, gallery_key(KeyCode::Escape));
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert!(gallery.app.inventories[&id].grid().preview().is_none());
        assert_eq!(ui.tree.focused(), Some(blade));
        Ok(())
    }

    #[test]
    fn multi_dpi_preserves_logical_layout_and_prevents_fractional_wrap() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        assert_eq!(id, APP_SURFACE);
        gallery.app.theme = GalleryTheme::Dark;
        let mut capture = if let Some(dir) = std::env::var_os("FRET_CAPTURE_P46_DPI_PNG_DIR") {
            let dir = PathBuf::from(dir);
            std::fs::create_dir_all(&dir)?;
            let instance = wgpu::Instance::default();
            let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
            let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
            let renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
            Some((dir, device, queue, renderer))
        } else {
            None
        };
        let mut baseline = BTreeMap::new();
        for scale_factor in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let screen = UiSurface::Offscreen {
                width: WINDOW_SIZE[0] as f32,
                height: WINDOW_SIZE[1] as f32,
                scale_factor,
            };
            step_headless(&mut gallery, id, &mut ui, screen)?;
            let parent = |node| ui.tree.parent(node).ok_or("missing workspace parent");
            let mut check = |name, node| {
                let bounds = ui.tree.bounds(node).expect("workspace layout");
                assert!(
                    bounds.width > 0.0 && bounds.height > 0.0,
                    "{name}: {bounds:?}"
                );
                let actual = [bounds.x, bounds.y, bounds.width, bounds.height];
                let expected = *baseline.entry(name).or_insert(actual);
                assert!(
                    actual
                        .into_iter()
                        .zip(expected)
                        .all(|(a, b)| (a - b).abs() <= 1.0),
                    "{name} at {scale_factor}x: {actual:?} vs {expected:?}"
                );
            };
            for key in ["showcase_bar", "workspace_page", "card"] {
                check(key, verification::required(&ui, key)?);
            }
            for (detail, badge) in [
                ("PNG · 1920 × 1080", "Ready"),
                ("JPEG · 960 × 540", "Saved"),
            ] {
                let text = verification::text_node(&ui, detail)?;
                let metrics = gallery
                    .text_cache
                    .full_text_metrics(&ui.tree, text)
                    .ok_or("missing export metrics")?;
                assert_eq!(metrics.lines(), 1, "{detail} at {scale_factor}x");
                let row = parent(parent(text)?)?;
                check(detail, row);
                check(badge, parent(verification::text_node(&ui, badge)?)?);
                let card = parent(parent(row)?)?;
                check("recent exports", card);
                check("workspace sidebar", parent(card)?);
            }
            if let Some((dir, device, queue, renderer)) = &mut capture
                && matches!(scale_factor, 1.0 | 1.5 | 2.0)
            {
                let path = dir.join(format!("gallery-app-dark-{scale_factor}x.png"));
                render_png(
                    device,
                    queue,
                    renderer,
                    &ui,
                    &gallery.text_cache,
                    screen,
                    &path,
                )?;
            }
        }
        Ok(())
    }

    #[test]
    fn app_host_bootstrap_registers_gallery_surfaces() -> Result<()> {
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn(|| {
                let (host, _app, story_count) =
                    build_app_host(true).map_err(|error| error.to_string())?;
                let mut session = host.into_session().map_err(|error| error.to_string())?;
                for id in [APP_SURFACE, STUDIO_SURFACE, DUAL_SURFACE, CATALOG_SURFACE] {
                    assert!(
                        session.surface_mut(id).is_some(),
                        "missing gallery surface {id:?}"
                    );
                }
                for index in 0..story_count {
                    let id = story_surface_id(index).ok_or("gallery story surface ID overflow")?;
                    assert!(
                        session.surface_mut(id).is_some(),
                        "missing story surface {id:?}"
                    );
                }
                Ok::<(), String>(())
            })?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        Ok(())
    }

    fn press_key(
        gallery: &mut HeadlessGallery,
        id: SurfaceId,
        ui: &mut HostedSurface,
        code: KeyCode,
    ) -> InputResponse {
        let stroke = KeyStroke::logical(code, Default::default());
        let response = dispatch_gallery_event(
            gallery,
            id,
            ui,
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
        )
        .0;
        dispatch_gallery_event(gallery, id, ui, InputEvent::KeyUp { stroke });
        response
    }

    fn replace_text(
        gallery: &mut HeadlessGallery,
        id: SurfaceId,
        ui: &mut HostedSurface,
        node: NodeId,
        text: &str,
    ) -> Result<()> {
        assert!(ui.tree.set_focus_in(ui.root, node));
        let units = ui
            .tree
            .text_edit(node)
            .ok_or("Missing text editor")?
            .draft()
            .encode_utf16()
            .count();
        assert!(ui.tree.set_text_selection_utf16(node, [0, units]));
        assert!(
            dispatch_gallery_event(gallery, id, ui, InputEvent::TextCommit(text.into()))
                .0
                .consumed
        );
        Ok(())
    }

    #[test]
    fn gallery_channel_scrub_preserves_live_cancel_hue_and_exposure() -> Result<()> {
        use fret_inspector::color::{ColorNumber, ColorPicker};
        use verification::{by_label, by_role_label};

        let (mut gallery, id, mut ui) = headless_story("studio.gallery")?;
        let path = ui.store.path("studio.gallery.tint");
        let gray = Color::from_linear(0.25, 0.25, 0.25, 0.6);
        assert!(ui.store.set(path, gray.into()));
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let tint = by_label(&ui, "Tint")?;
        click_node(&mut gallery, id, &mut ui, tint, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let current = |ui: &HostedSurface| ui.store.get(path).unwrap().as_color().unwrap();
        let compare = |left: Color, right: Color| {
            assert!(
                left.to_array()
                    .into_iter()
                    .zip(right.to_array())
                    .all(|(l, r)| (l - r).abs() < 1e-5),
                "{left:?} != {right:?}"
            );
        };

        let hue = by_role_label(&ui, SemanticsRole::SpinButton, "Hue in degrees")?;
        replace_text(&mut gallery, id, &mut ui, hue, "120")?;
        press_key(&mut gallery, id, &mut ui, KeyCode::Enter);
        compare(current(&ui), gray);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;

        let handle = gallery.app.mounts[&id]
            .live_nodes()
            .find_map(|node| {
                let owner = ui.controls.part_owner(node)?;
                let control = ui.controls.state(owner.control())?;
                (ui.tree.semantic_node(node)?.label.as_deref() == Some("Saturation"))
                    .then(|| control.part(fret_base::PartId("handle")))
                    .flatten()
            })
            .ok_or("Missing saturation scrub handle")?;
        let bounds = ui.tree.visual_bounds(handle).unwrap();
        let start = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        assert_eq!(ui.tree.hit_test(ui.root, start), Some(handle));
        let primary = PointerButton::Primary;
        let mut reference = ColorPicker::new(gray)?;
        reference.set_number(ColorNumber::Hue, 120.)?;
        for commit in [false, true] {
            dispatch_gallery_event(
                &mut gallery,
                id,
                &mut ui,
                PointerPhase::Down(primary).at(PointerId::Mouse, start),
            );
            for (total, saturation) in [(20., 0.2), (40., 0.4)] {
                dispatch_gallery_event(
                    &mut gallery,
                    id,
                    &mut ui,
                    PointerPhase::Move([20., 0.])
                        .at(PointerId::Mouse, [start[0] + total, start[1]]),
                );
                reference.set_number(ColorNumber::Saturation, saturation)?;
                compare(current(&ui), reference.linear());
                step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            }
            let terminal = if commit {
                PointerPhase::Up(primary).at(PointerId::Mouse, [start[0] + 40., start[1]])
            } else {
                InputEvent::PointerCancel {
                    id: PointerId::Mouse,
                }
            };
            dispatch_gallery_event(&mut gallery, id, &mut ui, terminal);
            compare(current(&ui), if commit { reference.linear() } else { gray });
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        }

        let base = reference.linear();
        let initial_ev = reference.exposure().ev();
        for ev in [initial_ev + 1., initial_ev] {
            let input = by_role_label(&ui, SemanticsRole::SpinButton, "Exposure in stops")?;
            replace_text(&mut gallery, id, &mut ui, input, &format!("={ev}"))?;
            press_key(&mut gallery, id, &mut ui, KeyCode::Enter);
            reference.set_number(ColorNumber::Exposure, ev)?;
            compare(current(&ui), reference.linear());
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        }
        compare(current(&ui), base);
        Ok(())
    }

    #[test]
    fn flagship_live_click_changes_the_schedule() -> Result<()> {
        use verification::by_label;
        let (mut gallery, id, mut ui) = headless_story("app.datetime")?;
        let screen = UiSurface::Offscreen {
            width: 748.0,
            height: 720.0,
            scale_factor: 1.0,
        };
        step_headless(&mut gallery, id, &mut ui, screen)?;
        let calendar = ui
            .store
            .find_path("datetime.story.calendar")
            .ok_or("calendar view")?;
        let before = ui.store.get(calendar).cloned();
        let month = by_label(&ui, "Next month")?;
        let rect = ui.tree.visual_bounds(month).unwrap();
        let origin = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
        let outside = [rect.x - 25.0, origin[1]];
        let primary = PointerButton::Primary;
        for (phase, point) in [
            (PointerPhase::Up(primary), origin),
            (PointerPhase::Down(primary), outside),
            (PointerPhase::Up(primary), origin),
            (PointerPhase::Down(primary), origin),
            (PointerPhase::Move([outside[0] - origin[0], 0.0]), outside),
            (PointerPhase::Up(primary), origin),
        ] {
            dispatch_gallery_event(&mut gallery, id, &mut ui, phase.at(PointerId::Mouse, point));
            assert_eq!(ui.store.get(calendar), before.as_ref());
        }
        click_node(&mut gallery, id, &mut ui, month, screen)?;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert_ne!(ui.store.get(calendar), before.as_ref());
        let previous = by_label(&ui, "Previous month")?;
        let order = ui
            .tree
            .sequential_focus_order(ui.root, fret_core::SeatId::PRIMARY);
        let index = order
            .iter()
            .position(|node| *node == previous)
            .ok_or("Calendar navigation missing from Tab order")?;
        assert!(
            ui.tree
                .set_focus_in(ui.root, order[(index + order.len() - 1) % order.len()])
        );
        assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Tab).consumed);
        assert_eq!(ui.tree.focused(), Some(previous));
        assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Enter).consumed);
        step_headless(&mut gallery, id, &mut ui, screen)?;
        verification::by_role_label(&ui, SemanticsRole::Grid, "February 2026")?;
        assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Space).consumed);
        step_headless(&mut gallery, id, &mut ui, screen)?;
        let grid = verification::by_role_label(&ui, SemanticsRole::Grid, "January 2026")?;
        assert!(ui.tree.set_focus_in(ui.root, grid));
        let before = ui.store.get(calendar).cloned();
        let stroke = KeyStroke::logical(
            KeyCode::Arrow(fret_core::NavDirection::Right),
            Default::default(),
        );
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
        );
        dispatch_gallery_event(&mut gallery, id, &mut ui, InputEvent::KeyUp { stroke });
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert_ne!(ui.store.get(calendar), before.as_ref());
        ux_smoke::assert_no_origin_ghost_buttons(&ui.tree);
        Ok(())
    }

    #[test]
    fn schedule_arrows_move_real_segment_focus_and_blur_commits() -> Result<()> {
        use fret_core::NavDirection::{Down, Left, Right, Up};
        let (mut gallery, id, mut ui) = headless_story("app.datetime")?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let control = |tag| {
            gallery.app.mounts[&id]
                .live_nodes()
                .find(|&node| gallery.app.mounts[&id].tag(node) == Some(tag))
                .unwrap()
        };
        let field = control("date_field");
        let time = control("time_picker");
        let composite = control("date_time_picker");
        let segments = |ui: &HostedSurface, owner, labels: [&str; 2]| {
            labels.map(|label| verification::descendant_with_label(ui, owner, label).unwrap())
        };
        for ([first, second], path, expected) in [
            (
                segments(&ui, field, ["Year", "Month"]),
                "datetime.story.field",
                "2026-03-14",
            ),
            (
                segments(&ui, time, ["Hours", "Minutes"]),
                "datetime.story.time",
                "09:31:00",
            ),
            (
                segments(&ui, composite, ["Year", "Month"]),
                "datetime.story.composite",
                "2026-03-14T09:30:00",
            ),
        ] {
            assert!(ui.tree.set_focus_in(ui.root, first));
            assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Arrow(Right)).consumed);
            assert_eq!(ui.tree.focused(), Some(second));
            assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Arrow(Left)).consumed);
            assert_eq!(ui.tree.focused(), Some(first));
            press_key(&mut gallery, id, &mut ui, KeyCode::Arrow(Right));
            press_key(&mut gallery, id, &mut ui, KeyCode::Arrow(Up));
            let root = verification::by_label(&ui, "Next month")?;
            assert!(ui.tree.set_focus_in(ui.root, root));
            assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Arrow(Down)).consumed);
            let value = ui
                .store
                .get(ui.store.find_path(path).unwrap())
                .and_then(UiValue::as_object)
                .and_then(|view| view.get("value"))
                .and_then(UiValue::as_str);
            assert_eq!(value, Some(expected), "{path}");
        }
        Ok(())
    }

    #[test]
    fn studio_gallery_edits_tint_and_preview_mesh() -> Result<()> {
        use verification::by_label;
        let (mut gallery, id, mut ui) = headless_story("studio.gallery")?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let tint = by_label(&ui, "Tint")?;
        click_node(&mut gallery, id, &mut ui, tint, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let plane = verification::required(&ui, "color-picker-sv")?;
        click_node(&mut gallery, id, &mut ui, plane, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let color = ui.store.path("studio.gallery.tint");
        assert!(
            matches!(ui.store.get(color), Some(UiValue::Color(value))
            if *value != Color::from_srgb8(0x80, 0xac, 0xde, 0xff)),
            "{}",
            gallery.app.status
        );
        let hex = verification::by_role_label(&ui, SemanticsRole::TextInput, "Hex color")?;
        replace_text(&mut gallery, id, &mut ui, hex, "#339966")?;
        press_key(&mut gallery, id, &mut ui, KeyCode::Enter);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let valid = ui.store.get(color).cloned().unwrap();
        let value = valid.as_color().unwrap();
        let expected = Color::from_srgb8(0x33, 0x99, 0x66, 0xff);
        assert!(
            (value.r - expected.r).abs() < 0.0001
                && (value.g - expected.g).abs() < 0.0001
                && (value.b - expected.b).abs() < 0.0001,
            "{value:?}"
        );
        replace_text(&mut gallery, id, &mut ui, hex, "invalid")?;
        press_key(&mut gallery, id, &mut ui, KeyCode::Enter);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(
            ui.tree
                .semantic_flags(hex)
                .contains(SemanticsFlags::INVALID)
        );
        assert_eq!(ui.store.get(color), Some(&valid));
        press_key(&mut gallery, id, &mut ui, KeyCode::Escape);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(ui.store.get(color), Some(&valid));
        if by_label(&ui, "Close color picker").is_err() {
            click_node(&mut gallery, id, &mut ui, tint, SCREEN)?;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        }
        let close = by_label(&ui, "Close color picker")?;
        click_node(&mut gallery, id, &mut ui, close, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(by_label(&ui, "Close color picker").is_err());
        click_node(&mut gallery, id, &mut ui, tint, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let hex = verification::by_role_label(&ui, SemanticsRole::TextInput, "Hex color")?;
        assert_eq!(ui.tree.text_edit(hex).unwrap().draft(), "#339966");
        assert!(
            !ui.tree
                .semantic_flags(hex)
                .contains(SemanticsFlags::INVALID)
        );
        use fret_core::semantics::{SemanticActionRequest, SemanticsActions};
        let saved_count = |gallery: &HeadlessGallery| {
            let mount = &gallery.app.mounts[&id];
            mount
                .live_nodes()
                .filter(|&node| mount.part(node) == Some("saved_swatch"))
                .count()
        };
        let before = saved_count(&gallery);
        let save = by_label(&ui, "Save swatch")?;
        click_node(&mut gallery, id, &mut ui, save, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(saved_count(&gallery), before + 1, "{}", gallery.app.status);
        let saturation = verification::by_role_label(&ui, SemanticsRole::SpinButton, "Saturation")?;
        let request = SemanticActionRequest::new(
            &ui.tree,
            saturation,
            SemanticsActions::SET_VALUE,
            Some(0.1),
        );
        assert!(gallery.app.handle_semantic_action(id, &mut ui, request));
        let committed = ui.store.get(color).cloned().unwrap();
        assert_ne!(committed, valid);
        let plane = verification::required(&ui, "color-picker-sv")?;
        let bounds = ui.tree.visual_bounds(plane).unwrap();
        let start = [
            bounds.x + bounds.width * 0.85,
            bounds.y + bounds.height * 0.2,
        ];
        let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start);
        assert!(
            dispatch_gallery_event(&mut gallery, id, &mut ui, down)
                .0
                .consumed
        );
        assert_ne!(ui.store.get(color), Some(&committed));
        gallery
            .app
            .gallery_tints
            .get_mut(&id)
            .unwrap()
            .close(&mut ui)?;
        assert_eq!(ui.store.get(color), Some(&committed));
        let close = by_label(&ui, "Close color picker")?;
        click_node(&mut gallery, id, &mut ui, close, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let choose = by_label(&ui, "Choose Preview Mesh")?;
        click_node(&mut gallery, id, &mut ui, choose, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let panel = verification::required(&ui, "asset-picker-panel")?;
        let search = verification::by_role_label(&ui, SemanticsRole::TextInput, "Search assets")?;
        replace_text(&mut gallery, id, &mut ui, search, "CAM")?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(verification::descendant_with_label(&ui, panel, "Telescope").is_err());
        verification::descendant_with_label(&ui, panel, "Camera")?;
        replace_text(&mut gallery, id, &mut ui, search, "none")?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(verification::descendant_with_label(&ui, panel, "Camera").is_err());
        assert!(
            ui.tree
                .snapshot(SnapshotMode::Public)
                .nodes()
                .iter()
                .any(|node| ui
                    .tree
                    .text_content(node.id())
                    .is_some_and(|text| text.as_str() == "No matching assets")
                    && ui.tree.eligibility(node.id()).is_painted())
        );
        let units = ui
            .tree
            .text_edit(search)
            .unwrap()
            .draft()
            .encode_utf16()
            .count();
        assert!(ui.tree.set_text_selection_utf16(search, [0, units]));
        assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Backspace).consumed);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        verification::descendant_with_label(&ui, panel, "Telescope")?;
        verification::descendant_with_label(&ui, panel, "Camera")?;
        let results = verification::required(&ui, "asset_picker_results")?;
        for (key, label) in [
            (KeyCode::Home, "Telescope"),
            (KeyCode::Arrow(fret_core::NavDirection::Down), "Camera"),
            (KeyCode::Arrow(fret_core::NavDirection::Up), "Telescope"),
            (KeyCode::End, "Camera"),
        ] {
            assert!(press_key(&mut gallery, id, &mut ui, key).consumed);
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            let current = ui
                .tree
                .semantic_node(results)
                .and_then(|node| node.active_descendant)
                .ok_or("no active preview result")?;
            assert_eq!(
                ui.tree
                    .semantic_node(current)
                    .as_ref()
                    .and_then(|node| node.label.as_deref()),
                Some(label)
            );
        }
        assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Escape).consumed);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(!ui.tree.eligibility(panel).is_painted());
        click_node(&mut gallery, id, &mut ui, choose, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let search = verification::by_role_label(&ui, SemanticsRole::TextInput, "Search assets")?;
        assert!(ui.tree.set_focus_in(ui.root, search));
        replace_text(&mut gallery, id, &mut ui, search, "cam")?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(
            press_key(
                &mut gallery,
                id,
                &mut ui,
                KeyCode::Arrow(fret_core::NavDirection::Down)
            )
            .consumed
        );
        assert_ne!(ui.tree.focused(), Some(search));
        assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Enter).consumed);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(
            ui.tree
                .text_content(choose)
                .is_some_and(|text| text.as_str() == "Camera")
                || ui.tree.children(choose).iter().any(|&node| ui
                    .tree
                    .text_content(node)
                    .is_some_and(|text| text.as_str() == "Camera"))
        );
        ux_smoke::assert_no_origin_ghost_buttons(&ui.tree);
        Ok(())
    }

    #[test]
    fn registry_directory_override_applies_to_package_loading_and_story_discovery() -> Result<()> {
        const CHILD: &str = "FRET_GALLERY_REGISTRIES_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let root = PathBuf::from(std::env::var_os("FRET_REGISTRIES_DIR").unwrap());
            let package_error = package::compile(
                "app_showcase.fret",
                &[
                    ("app_showcase.fret", APP_SHOWCASE),
                    ("chrome.fret", GALLERY_CHROME),
                ],
                &[("app", "fret-ui-app")],
                &custom_tags(),
            )
            .err()
            .ok_or("package loading ignored the empty registry directory")?;
            let story_error = StoryCatalog::discover()
                .err()
                .ok_or("story discovery ignored the empty registry directory")?;
            assert!(
                package_error
                    .to_string()
                    .contains(root.join("fret-ui-app").to_string_lossy().as_ref()),
                "{package_error}"
            );
            assert!(
                story_error
                    .to_string()
                    .contains(root.join("stories/src").to_string_lossy().as_ref()),
                "{story_error}"
            );
            return Ok(());
        }

        let empty = tempfile::tempdir()?;
        let child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "native::tests::registry_directory_override_applies_to_package_loading_and_story_discovery",
            ])
            .env(CHILD, "1")
            .env("FRET_REGISTRIES_DIR", empty.path())
            .output()?;
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed; 0 failed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        Ok(())
    }

    #[test]
    fn dual_chrome_switches_the_theme_on_showcases_and_a_catalog_story() -> Result<()> {
        let (mut gallery, [mut app, mut studio, (id, mut dual)]) = HeadlessGallery::new()?;
        let module = gallery.app.mounts[&APP_SURFACE]
            .module()
            .ok_or("expected showcase module")?;
        let (_, read_only, ty) = module
            .public_bundle_externs()?
            .into_iter()
            .find(|&(name, _, _)| name == RENDER_QUALITY)
            .ok_or("App showcase is missing its render quality extern")?;
        let ty = module
            .bundle_host_type(ty)
            .ok_or("invalid render quality type")?;
        assert!(!read_only);
        assert!(ty.nonnull.is_some());
        assert_eq!(ty.scalar, Some(fret_data::ValueKind::Str));
        let path = app
            .1
            .store
            .find_path(RENDER_QUALITY)
            .ok_or("missing host render quality")?;
        assert_eq!(app.1.store.public_value(path), Some(&text("Balanced")));

        let catalog = StoryCatalog::discover()?;
        let story = catalog
            .iter()
            .find(|story| story.header.id == "studio.workspace")
            .ok_or("missing Studio workspace story")?;
        let story_id = story_surface_id(0).ok_or("missing story surface id")?;
        let (mut story_ui, mount) = mount_story(story_id, story)?;
        gallery.app.mounts.insert(story_id, mount);
        let mut colors = Vec::new();
        let mut stage_colors = Vec::new();
        let mut collection_inks = Vec::new();
        for (label, expected) in [
            ("Light", GalleryTheme::Light),
            ("High contrast", GalleryTheme::HighContrast),
            ("Dark", GalleryTheme::Dark),
        ] {
            step_headless(&mut gallery, id, &mut dual, SCREEN)?;
            let button = verification::by_label(&dual, label)?;
            let (commands, _) = click_node(&mut gallery, id, &mut dual, button, SCREEN)?;
            assert!(matches!(
                commands.as_slice(),
                [HostCommand::Redraw(APP_SURFACE), HostCommand::Redraw(STUDIO_SURFACE),
                 HostCommand::Redraw(DUAL_SURFACE), HostCommand::Redraw(target)] if *target == story_id
            ));
            assert_eq!(gallery.app.theme, expected);
            let mut color = None;
            for (surface, ui) in [
                (app.0, &mut app.1),
                (studio.0, &mut studio.1),
                (id, &mut dual),
                (story_id, &mut story_ui),
            ] {
                step_headless(&mut gallery, surface, ui, SCREEN)?;
                let bar = verification::required(ui, "showcase_bar")?;
                let background = ui.tree.style(bar).ok_or("missing chrome style")?.background;
                assert_eq!(background.a, 1.0);
                assert_eq!(background, *color.get_or_insert(background));
            }
            let background = color.unwrap();
            assert!(!colors.contains(&background));
            colors.push(background);

            let stage = verification::required(&story_ui, "story_stage")?;
            let stage_color = story_ui
                .tree
                .style(stage)
                .ok_or("missing story stage style")?
                .background;
            assert!(!stage_colors.contains(&stage_color));
            stage_colors.push(stage_color);

            let cell_skin = gallery.app.mounts[&app.0]
                .named_node("collection_cell_style")
                .ok_or("missing collection cell style")?;
            let ink = app
                .1
                .tree
                .style(cell_skin)
                .ok_or("missing collection cell color")?
                .text_color;
            assert_eq!(ink.a, 1.0);
            assert!(!collection_inks.contains(&ink));
            collection_inks.push(ink);
        }
        let button = verification::by_label(&dual, "Studio")?;
        let (commands, _) = click_node(&mut gallery, id, &mut dual, button, SCREEN)?;
        assert!(matches!(
            commands.as_slice(),
            [
                HostCommand::Show(STUDIO_SURFACE),
                HostCommand::Redraw(STUDIO_SURFACE)
            ]
        ));
        assert!(gallery.app.errors.is_empty(), "{:?}", gallery.app.errors);
        Ok(())
    }

    #[test]
    fn resident_collection_rows_follow_the_active_theme() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        let mount = &gallery.app.mounts[&id];
        let slider = mount
            .live_nodes()
            .find_map(|node| {
                (mount.tag(node) == Some("slider"))
                    .then(|| ui.controls.control(node))
                    .flatten()
                    .map(|control| (node, control))
            })
            .expect("initial section has an attached slider");
        let section = mount
            .live_nodes()
            .find_map(|node| mount.state_path(Some(node), "section"))
            .ok_or("missing App gallery section state")?;
        assert!(ui.store.set(section, 3u64.into()));

        let mut row = None;
        let mut inks = Vec::new();
        for theme in [
            GalleryTheme::Dark,
            GalleryTheme::Light,
            GalleryTheme::HighContrast,
        ] {
            gallery.app.theme = theme;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            assert!(ui.tree.kind(slider.0).is_none());
            assert!(ui.controls.state(slider.1).is_none());
            let label = verification::text_node(&ui, "Review.png")?;
            assert_eq!(label, *row.get_or_insert(label));
            let ink = ui
                .tree
                .style(label)
                .ok_or("missing pooled row style")?
                .text_color;
            assert_eq!(ink.a, 1.0);
            assert!(!inks.contains(&ink));
            inks.push(ink);
        }
        Ok(())
    }

    #[test]
    fn interleaved_appearance_and_show_requests_redraw_without_errors() -> Result<()> {
        use fret_core::layout::Direction;

        let (mut gallery, [(app_id, app_ui), (studio_id, studio), (dual_id, dual)]) =
            HeadlessGallery::new()?;
        let catalog = StoryCatalog::discover()?;
        let (_, catalog_ui) =
            mount_catalog_index(&mut gallery.app, &catalog, compile_catalog_index(&catalog)?)?;
        let mut config = HostConfig::default();
        config.backend = fret_host::HostBackend::Cpu;
        let mut host = HostSession::new(config, catalog_ui);
        assert!(host.add_tab(app_id, app_ui, KeepLifecycle::Keep));
        assert!(host.add_tab(studio_id, studio, KeepLifecycle::Keep));
        assert!(host.add_tab(dual_id, dual, KeepLifecycle::Keep));

        let interval = Duration::from_millis(4);
        let redraw =
            |host: &mut HostSession, gallery: &mut HeadlessGallery, id, now| -> Result<Color> {
                let ui = host.surface_mut(id).ok_or("Gallery surface missing")?;
                let (mut input, environment) =
                    headless_frame_input(ui.root, SCREEN, gallery.text_scale);
                input.delta_seconds = interval.as_secs_f32();
                prepare_headless_frame(&mut gallery.app, id, ui, input, environment);
                let frame = ui.step_with_app_at(
                    id,
                    input,
                    now,
                    &mut gallery.text_cache,
                    gallery.app.as_mut(),
                )?;
                assert!(frame.repainted(), "{id:?}");
                assert!(!ui.draw_list().commands().is_empty(), "{id:?}");
                assert_eq!(
                    ui.tree.root_direction(),
                    if gallery.app.rtl {
                        Direction::Rtl
                    } else {
                        Direction::Ltr
                    }
                );
                let chrome = verification::required(ui, "showcase_bar")?;
                Ok(ui
                    .tree
                    .style(chrome)
                    .ok_or("Gallery chrome style missing")?
                    .background)
            };

        let mut now = Instant::now();
        let mut active = APP_SURFACE;
        let dark = redraw(&mut host, &mut gallery, active, now)?;
        for (round, (nav, next)) in [
            ("Studio", STUDIO_SURFACE),
            ("Dual", DUAL_SURFACE),
            ("App", APP_SURFACE),
        ]
        .into_iter()
        .cycle()
        .take(24)
        .enumerate()
        {
            let light = round % 4 < 2;
            let theme = if light { "Light" } else { "Dark" };
            let ui = host
                .surface_mut(active)
                .ok_or("Active Gallery surface missing")?;
            let direction =
                verification::by_label(ui, if gallery.app.rtl { "RTL" } else { "LTR" })?;
            let (commands, _) = click_node(&mut gallery, active, ui, direction, SCREEN)?;
            assert!(
                matches!(commands.as_slice(), [HostCommand::Redraw(target)] if *target == active),
                "round {round}: direction commands {commands:?}"
            );

            let appearance = verification::by_label(ui, theme)?;
            let (commands, _) = click_node(&mut gallery, active, ui, appearance, SCREEN)?;
            assert!(
                matches!(
                    commands.as_slice(),
                    [
                        HostCommand::Redraw(CATALOG_SURFACE),
                        HostCommand::Redraw(APP_SURFACE),
                        HostCommand::Redraw(STUDIO_SURFACE),
                        HostCommand::Redraw(DUAL_SURFACE)
                    ]
                ),
                "round {round}: theme commands {commands:?}"
            );

            let navigation = verification::by_label(ui, nav)?;
            let (commands, _) = click_node(&mut gallery, active, ui, navigation, SCREEN)?;
            assert!(
                matches!(commands.as_slice(), [HostCommand::Show(show), HostCommand::Redraw(target)] if *show == next && *target == next),
                "round {round}: navigation commands {commands:?}"
            );
            assert_eq!(host.prepare_show(gallery.app.as_mut(), next)?, None);
            assert_eq!(gallery.app.rtl, round % 2 == 0);
            assert_eq!(gallery.app.theme == GalleryTheme::Light, light);
            now += interval;
            let background = redraw(&mut host, &mut gallery, next, now)?;
            assert_eq!(background != dark, light, "round {round}");
            active = next;
        }
        assert!(gallery.app.errors.is_empty(), "{:?}", gallery.app.errors);
        Ok(())
    }

    #[test]
    fn gallery_cache_shares_libraries_across_story_workers() -> Result<()> {
        let catalog = StoryCatalog::discover()?;
        let cache = package::cache::LibraryCache::default();
        thread::scope(|scope| -> Result<()> {
            let mut workers = Vec::new();
            for id in ["app.controls", "app.workspace"] {
                let story = catalog.iter().find(|story| story.header.id == id).unwrap();
                let cache = &cache;
                workers.push(
                    thread::Builder::new()
                        .stack_size(STACK_BYTES)
                        .spawn_scoped(scope, move || {
                            story_package(story)
                                .unwrap()
                                .assert_matches_cold(cache, &custom_tags());
                        })?,
                );
            }
            for worker in workers {
                worker.join().unwrap();
            }
            Ok(())
        })?;
        use std::sync::atomic::Ordering::Relaxed;
        assert_eq!(cache.builds.load(Relaxed), 1);
        // Each worker builds only its own host package, never the six registries.
        assert_eq!(cache.compiled_packages.load(Relaxed), 2);
        Ok(())
    }

    #[test]
    fn gallery_cache_compiles_on_a_one_mib_stack() -> Result<()> {
        const CHILD: &str = "FRET_GALLERY_CACHE_STACK_CHILD";
        if std::env::var_os(CHILD).is_some() {
            thread::Builder::new()
                .stack_size(STACK_BYTES)
                .spawn(|| {
                    let catalog = StoryCatalog::discover().unwrap();
                    let story = catalog
                        .iter()
                        .find(|s| s.header.id == "app.controls")
                        .unwrap();
                    let first = compile_story(story).unwrap();
                    let repeat = compile_story(story).unwrap();
                    assert!(Arc::ptr_eq(
                        &first.source_snapshots[0],
                        &repeat.source_snapshots[0]
                    ));
                })?
                .join()
                .unwrap();
            println!("cached story complete");
            return Ok(());
        }
        // Separate processes exercise a cold library build, then a disk hit.
        // Each process also repeats the request to exercise the RAM hit.
        let temp = tempfile::tempdir()?;
        let run = || -> Result<()> {
            let child = std::process::Command::new(std::env::current_exe()?)
                .env(CHILD, "1")
                .env_remove("FRET_NO_TEST_CACHE")
                .env_remove("FRET_WORKBENCH_STACK_CHILD")
                .env("CARGO_TARGET_DIR", temp.path())
                .args([
                    "--exact",
                    "native::tests::gallery_cache_compiles_on_a_one_mib_stack",
                    "--nocapture",
                ])
                .output()?;
            assert!(
                child.status.success()
                    && String::from_utf8_lossy(&child.stdout).contains("cached story complete"),
                "{child:?}"
            );
            Ok(())
        };
        run()?;
        let namespace = fs::read_dir(temp.path())?.next().unwrap()?.path();
        let generation = fs::read_dir(namespace)?
            .flatten()
            .find(|entry| entry.path().is_dir())
            .unwrap();
        let entry = fs::read_dir(generation.path())?
            .flatten()
            .find(|entry| entry.path().extension().is_some_and(|ext| ext == "fretb"))
            .unwrap();
        let modified = entry.metadata()?.modified()?;
        run()?;
        assert_eq!(entry.path().metadata()?.modified()?, modified);
        Ok(())
    }

    #[test]
    fn gallery_mount_and_paint_fit_on_a_one_mib_stack() -> Result<()> {
        // Isolate the opt-out from other tests, including all scoped story workers.
        if package::cache_enabled() {
            let child = std::process::Command::new(std::env::current_exe()?)
                .env("FRET_WORKBENCH_STACK_CHILD", "1")
                .args([
                    "--exact",
                    "native::tests::gallery_mount_and_paint_fit_on_a_one_mib_stack",
                    "--nocapture",
                ])
                .output()?;
            let stdout = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && stdout.contains("1 MiB stack: gallery complete"),
                "cold gallery stack child failed: {}\n{stdout}\n{}",
                child.status,
                String::from_utf8_lossy(&child.stderr)
            );
            return Ok(());
        }
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn(|| {
                let (mut gallery, mut surfaces) =
                    HeadlessGallery::new().map_err(|error| error.to_string())?;
                for (id, ui) in &mut surfaces {
                    step_headless(&mut gallery, *id, ui, SCREEN)
                        .map_err(|error| error.to_string())?;
                    assert!(!ui.draw_list().commands().is_empty());
                }
                let (id, studio) = &mut surfaces[1];
                verify_studio_asset_selection(&mut gallery, *id, studio, SCREEN)
                    .map_err(|error| error.to_string())?;
                let catalog = StoryCatalog::discover().map_err(|error| error.to_string())?;
                let mut rest_blueprints = compile_catalog_on_small_stacks(&catalog, 1)
                    .map_err(|error| error.to_string())?
                    .into_iter();
                let mut first = true;
                let mut stories = mount_stories(
                    &mut gallery.app,
                    &mut surfaces,
                    &catalog,
                    catalog.iter().enumerate(),
                    |id, story| {
                        if first {
                            first = false;
                            // Exercise the full production `mount_story` compile+mount call stack on the 1 MiB stack.
                            mount_story(id, story)
                        } else {
                            mount_story_blueprint(
                                id,
                                story,
                                rest_blueprints.next().expect("compiled story"),
                            )
                        }
                    },
                )
                .map_err(|error| {
                    format!("showcases painted on a 1 MiB stack, catalog mount: {error}")
                })?;
                assert_eq!(stories.len(), catalog.iter().count());
                assert!(
                    stories.len() >= 32,
                    "expected full story catalog, got {}",
                    stories.len()
                );
                for ((id, ui), story) in stories.iter_mut().zip(catalog.iter()) {
                    let [width, height] = story.header.viewport;
                    let screen = UiSurface::Offscreen {
                        width: width as f32,
                        height: height as f32,
                        scale_factor: 1.0,
                    };
                    step_headless(&mut gallery, *id, ui, screen)
                        .map_err(|error| error.to_string())?;
                    assert!(!ui.draw_list().commands().is_empty());
                }
                verify_story_store_isolation(&mut gallery, &mut stories, &surfaces);
                verify_gallery_tabs(surfaces, stories);
                println!("1 MiB stack: gallery complete");
                Ok::<(), String>(())
            })?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        Ok(())
    }

    fn compile_catalog_on_small_stacks(
        catalog: &StoryCatalog,
        skip: usize,
    ) -> Result<Vec<UiBlueprint>> {
        let stories: Vec<_> = catalog.iter().skip(skip).collect();
        let workers = std::thread::available_parallelism().map_or(1, |count| count.get().min(4));
        let chunk_size = stories.len().div_ceil(workers).max(1);
        // Keep compilation within the same stack budget as the mount and paint test.
        std::thread::scope(|scope| {
            let mut pending = Vec::new();
            for stories in stories.chunks(chunk_size) {
                pending.push(
                    std::thread::Builder::new()
                        .stack_size(STACK_BYTES)
                        .spawn_scoped(scope, move || {
                            stories
                                .iter()
                                .map(|story| {
                                    compile_story(story).map_err(|error| {
                                        format!(
                                            "story `{}` ({}): {error}",
                                            story.header.id, story.uri
                                        )
                                    })
                                })
                                .collect::<std::result::Result<Vec<_>, _>>()
                        })?,
                );
            }
            let mut blueprints = Vec::with_capacity(stories.len());
            for worker in pending {
                blueprints.extend(
                    worker
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?,
                );
            }
            Ok(blueprints)
        })
    }

    fn verify_gallery_tabs(
        [(_, primary), (studio_id, studio), (dual_id, dual)]: GallerySurfaces,
        stories: Vec<GallerySurface>,
    ) {
        let mut host = HostSession::new(HostConfig::default(), primary);
        assert!(host.add_tab(studio_id, studio, KeepLifecycle::Keep));
        assert!(host.add_tab(dual_id, dual, KeepLifecycle::Keep));
        for (id, ui) in stories {
            assert!(host.add_tab(id, ui, KeepLifecycle::Keep));
        }
    }

    #[test]
    fn headless_font_generics_are_fixed_to_bundled_faces() {
        let mut text = showcase_fonts(true);
        let fonts = text.font_collection_mut();
        let sans = fonts.family_id("Noto Sans").unwrap();
        let mono = fonts.family_id("Fira Mono").unwrap();
        assert!(fonts.family_id("Inter Variable").is_some());
        assert!(fonts.family_id("JetBrains Mono").is_some());
        for generic in [GenericFamily::SystemUi, GenericFamily::SansSerif] {
            assert!(fonts.generic_families(generic).eq([sans]));
        }
        for generic in [GenericFamily::UiMonospace, GenericFamily::Monospace] {
            assert!(fonts.generic_families(generic).eq([mono, sans]));
        }
    }

    #[test]
    fn catalog_surfaces_follow_the_showcase_theme_0() -> Result<()> {
        verify_catalog_themes(0)
    }

    #[test]
    fn catalog_surfaces_follow_the_showcase_theme_1() -> Result<()> {
        verify_catalog_themes(1)
    }

    #[test]
    fn catalog_surfaces_follow_the_showcase_theme_2() -> Result<()> {
        verify_catalog_themes(2)
    }

    #[test]
    fn catalog_surfaces_follow_the_showcase_theme_3() -> Result<()> {
        verify_catalog_themes(3)
    }

    fn verify_catalog_themes(batch: usize) -> Result<()> {
        let (mut gallery, mut showcases) = HeadlessGallery::new()?;
        let catalog = StoryCatalog::discover()?;
        let batch_stories: Vec<_> = catalog.iter().enumerate().skip(batch).step_by(4).collect();
        let workers = std::thread::available_parallelism().map_or(1, |count| count.get().min(4));
        let chunk_size = batch_stories.len().div_ceil(workers).max(1);
        let blueprints: Vec<UiBlueprint> =
            std::thread::scope(|scope| -> Result<Vec<UiBlueprint>> {
                let mut pending = Vec::new();
                for chunk in batch_stories.chunks(chunk_size) {
                    pending.push(
                        std::thread::Builder::new()
                            .stack_size(STACK_BYTES)
                            .spawn_scoped(scope, move || {
                                chunk
                                    .iter()
                                    .map(|(_, story)| {
                                        compile_story(story).map_err(|error| {
                                            format!(
                                                "story `{}` ({}): {error}",
                                                story.header.id, story.uri
                                            )
                                        })
                                    })
                                    .collect::<std::result::Result<Vec<_>, _>>()
                            })?,
                    );
                }
                let mut out = Vec::with_capacity(batch_stories.len());
                for worker in pending {
                    out.extend(
                        worker
                            .join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?,
                    );
                }
                Ok(out)
            })?;
        let mut compiled = blueprints.into_iter();
        let mut views = mount_stories(
            &mut gallery.app,
            &mut showcases,
            &catalog,
            batch_stories.iter().copied(),
            |id, story| mount_story_blueprint(id, story, compiled.next().expect("compiled story")),
        )?;
        assert_eq!(views.len(), batch_stories.len());
        for ((id, ui), (_, story)) in views.iter_mut().zip(batch_stories.iter().copied()) {
            let palette_open = ui.store.path(PALETTE_OPEN_PATH);
            let mut backgrounds = Vec::new();
            let mut chrome_backgrounds = Vec::new();
            let mut palette_backgrounds = Vec::new();
            let mut coexistence_backgrounds = Vec::new();
            for theme in [
                GalleryTheme::Dark,
                GalleryTheme::Light,
                GalleryTheme::HighContrast,
            ] {
                gallery.app.theme = theme;
                step_headless(&mut gallery, *id, ui, SCREEN)?;
                let stage = verification::required(ui, "story_stage")?;
                backgrounds.push(
                    ui.tree
                        .style(stage)
                        .ok_or("missing story stage")?
                        .background,
                );
                let chrome = verification::required(ui, "showcase_bar")?;
                chrome_backgrounds.push(
                    ui.tree
                        .style(chrome)
                        .ok_or("missing showcase bar")?
                        .background,
                );
                if story.header.id == "coexistence" {
                    let scroll = ui.tree.children(stage)[0];
                    let root_col = ui.tree.children(scroll)[0];
                    coexistence_backgrounds.push(
                        ui.tree
                            .style(root_col)
                            .ok_or("missing coexistence root")?
                            .background,
                    );
                }
                assert!(!ui.draw_list().commands().is_empty());
                if story.header.fixture == Some(StoryFixture::StudioWorkspace) {
                    if let Ok(outline) = verification::required(ui, "outline") {
                        let control = ui.controls.control(outline).ok_or("missing outliner")?;
                        let outliner = ui.controls.tree_view(control).ok_or("missing tree view")?;
                        assert!(
                            outliner
                                .row_node_by_key(&fret_base::RowKey::Uint(stories::CAMERA))
                                .is_some()
                        );
                    } else {
                        let _ = verification::required(ui, "outline-inline")?;
                        let _ = verification::text_node(ui, "Camera Rig")?;
                    }
                }

                // A parked palette defers paint bindings until it becomes visible.
                assert!(ui.store.set(palette_open, UiValue::Bool(true)));
                step_headless(&mut gallery, *id, ui, SCREEN)?;
                let palette = palette_panel(ui).ok_or("missing open command palette panel")?;
                assert!(ui.tree.eligibility(palette).is_painted());
                palette_backgrounds.push(
                    ui.tree
                        .style(palette)
                        .ok_or("missing command palette panel style")?
                        .background,
                );
                assert!(ui.store.set(palette_open, UiValue::Bool(false)));
                step_headless(&mut gallery, *id, ui, SCREEN)?;
                assert!(palette_panel(ui).is_none());
            }
            assert_ne!(backgrounds[0], backgrounds[1]);
            assert_ne!(backgrounds[0], backgrounds[2]);
            assert_ne!(chrome_backgrounds[0], chrome_backgrounds[1]);
            assert_ne!(chrome_backgrounds[0], chrome_backgrounds[2]);
            assert_ne!(
                palette_backgrounds[0], palette_backgrounds[1],
                "{} palette in light theme",
                story.header.id
            );
            assert_ne!(
                palette_backgrounds[0], palette_backgrounds[2],
                "{} palette in high contrast theme",
                story.header.id
            );
            if story.header.id == "coexistence" {
                assert_ne!(coexistence_backgrounds[0], coexistence_backgrounds[1]);
                assert_ne!(coexistence_backgrounds[0], coexistence_backgrounds[2]);
            }
        }

        Ok(())
    }

    fn verify_story_store_isolation(
        gallery: &mut HeadlessGallery,
        views: &mut [GallerySurface],
        showcases: &GallerySurfaces,
    ) {
        let workspace = gallery.app.story_surfaces["showcase.story.app.workspace"];
        let (_, ui) = views.iter_mut().find(|(id, _)| *id == workspace).unwrap();
        gallery.app.set_local(workspace, ui, "samples", 24.0.into());
        let local = gallery.app.local_path(workspace, ui, "samples").unwrap();
        assert_eq!(ui.store.get(local), Some(&24.0.into()));
        let (_, app) = &showcases[0];
        let app_samples = gallery.app.local_path(APP_SURFACE, app, "samples").unwrap();
        assert_eq!(app.store.get(app_samples), Some(&8.0.into()));
    }

    #[test]
    fn settings_drafts_validate_save_undo_discard_and_detect_stale_revisions() -> Result<()> {
        let (mut gallery, [_, _, (id, mut ui)]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        verify_settings(&mut gallery, &mut ui, SCREEN)
    }

    #[test]
    fn settings_form_uses_the_mounted_dual_component_state() -> Result<()> {
        let (mut gallery, [_, _, (id, mut ui)]) = HeadlessGallery::new()?;
        let mount = &gallery.app.mounts[&id];
        let form = &mut gallery.app.settings;
        let store = &mut ui.store;
        let path = |name| mount.state_path(None, name).expect("missing Dual state");

        form.open(store, mount);
        assert_eq!(store.get(path("settings_open")), Some(&true.into()));
        assert_eq!(store.get(path("draft_name")), Some(&text("Atlas")));
        assert_eq!(store.get(path("draft_samples")), Some(&text("8")));

        assert!(store.set(path("draft_samples"), text("65")));
        assert!(!form.save(store, mount));
        form.refresh(store, mount);
        assert_eq!(store.get(path("settings_dirty")), Some(&true.into()));
        assert_eq!(
            store.get(path("settings_error")),
            Some(&text("Samples must be a whole number from 1 to 64."))
        );
        assert!(settings::change_samples_in_host(store, 24));
        form.refresh(store, mount);
        assert_eq!(store.get(path("settings_stale")), Some(&true.into()));
        assert!(!form.save(store, mount));

        form.open(store, mount);
        form.refresh(store, mount);
        assert_eq!(store.get(path("draft_samples")), Some(&text("24")));
        assert_eq!(store.get(path("settings_stale")), Some(&false.into()));
        assert_eq!(store.get(path("settings_error")), Some(&text("")));
        assert!(store.set(path("draft_name"), text("Atlas Review")));
        assert!(store.set(path("draft_samples"), text("32")));
        assert!(form.save(store, mount));
        assert_eq!(store.get(path("settings_open")), Some(&false.into()));
        let committed = store.find_path(settings::SETTINGS_PATH).unwrap();
        assert_eq!(
            store.get(committed),
            Some(&record([
                ("name", text("Atlas Review")),
                ("samples", 32.into())
            ]))
        );
        assert!(form.undo(store));
        assert_eq!(
            store.get(committed),
            Some(&record([("name", text("Atlas")), ("samples", 24.into())]))
        );
        Ok(())
    }

    #[test]
    fn headless_click_lays_out_a_moved_target_before_picking() -> Result<()> {
        use fret_core::layout::Length;

        let (mut gallery, _) = HeadlessGallery::new()?;
        let id = DUAL_SURFACE;
        let mut store = DataStore::new();
        let x = store.path("test.button_x");
        assert!(store.set(x, Length::Px(10.0).into()));
        let (mut ui, mount) = mount_gallery(
            id,
            fret_data::parse_blueprint(
                r#"
                @fret(1)

                extern readonly button_x: Length = "test.button_x"
                action theme(String) = "showcase.theme"
                export component DualShowcase() {
                    row(w: .fill, h: .fill, pad_top: 10px) {
                        frame(key: "spacer", w: button_x, h: 1px)
                        button(
                            key: "theme_light",
                            w: 48dp,
                            h: 28dp,
                            a11y_label: "Light",
                        ) {
                            on click => emit theme("light")
                        }
                    }
                }
                "#,
            )?,
            &[],
            "DualShowcase",
            store,
            EnvironmentScope::Surface,
        )?;
        ui.controls.attach(&mut ui.tree, &mut ui.store, &mount)?;
        gallery.app.mounts.insert(id, mount);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let button = verification::required(&ui, "theme_light")?;
        let old = ui
            .tree
            .visual_bounds(button)
            .ok_or("missing Light button bounds")?;
        assert_eq!(old.x, 10.0);
        assert!(ui.store.set(x, Length::Px(128.0).into()));
        assert_eq!(ui.tree.visual_bounds(button), Some(old));

        click_node(&mut gallery, id, &mut ui, button, SCREEN)?;
        assert_eq!(gallery.app.theme, GalleryTheme::Light);
        assert_eq!(ui.tree.visual_bounds(button).unwrap().x, 128.0);
        Ok(())
    }

    #[test]
    fn app_gallery_disclosure_card_updates_its_bindings() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        select_page(&mut gallery, &mut ui, SCREEN, "Craft")?;

        use fret_core::semantics::SemanticsRole;

        for (role, label, path, before, after) in [
            (
                SemanticsRole::Tab,
                "History",
                "workspace_tab",
                1u64.into(),
                2u64.into(),
            ),
            (
                SemanticsRole::Button,
                "Output",
                "expanded",
                1u64.into(),
                2u64.into(),
            ),
            (
                SemanticsRole::Button,
                "Color management",
                "details_open",
                false.into(),
                true.into(),
            ),
            (
                SemanticsRole::Switch,
                "Show transfer activity",
                "transfer_active",
                false.into(),
                true.into(),
            ),
        ] {
            let node = verification::by_role_label(&ui, role, label)?;
            let path = gallery.app.local_path(id, &ui, path).unwrap();
            assert_eq!(ui.store.get(path), Some(&before), "{label}");
            let _ = ui.tree.scroll_into_view(ui.root, node);
            click_node(&mut gallery, id, &mut ui, node, SCREEN)?;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            assert_eq!(ui.store.get(path), Some(&after), "{label}");
        }
        verification::by_role_label(
            &ui,
            fret_core::semantics::SemanticsRole::Status,
            "Preparing preview",
        )?;
        verification::scroll_page(&mut gallery, &mut ui, SCREEN)?;
        Ok(())
    }

    #[test]
    fn app_staples_and_pooled_collections_use_the_gallery_paths() -> Result<()> {
        use fret_core::semantics::{SemanticsRole, SortDirection};

        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        select_page(&mut gallery, &mut ui, SCREEN, "Collections")?;
        let table = verification::required(&ui, "data_table")?;
        let headers = verification::required(&ui, "data_table_columns")?;
        let viewport = verification::required(&ui, "data_table_viewport")?;
        assert_eq!(
            ui.tree.semantic_node(table).map(|node| node.role),
            Some(SemanticsRole::Table)
        );
        assert_eq!(ui.tree.parent(headers), Some(table));
        assert_eq!(ui.tree.parent(viewport), Some(table));
        assert_eq!(
            ui.tree.semantic_node(headers).map(|node| node.role),
            Some(SemanticsRole::Row)
        );
        assert_ne!(
            ui.tree.semantic_node(viewport).map(|node| node.role),
            Some(SemanticsRole::Table)
        );
        let column_headers = ui
            .tree
            .children(headers)
            .iter()
            .filter(|&&child| {
                ui.tree.children(child).iter().any(|&node| {
                    ui.tree
                        .semantic_node(node)
                        .is_some_and(|node| node.role == SemanticsRole::ColumnHeader)
                })
            })
            .count();
        assert_eq!(column_headers, 2);
        let mut rows = 0;
        let mut pending = ui.tree.children(viewport).to_vec();
        while let Some(node) = pending.pop() {
            if ui
                .tree
                .semantic_node(node)
                .is_some_and(|node| node.role == SemanticsRole::Row)
            {
                rows += 1;
            } else {
                pending.extend_from_slice(ui.tree.children(node));
            }
        }
        assert_eq!(rows, collections::EXPORTS.len());

        let name = verification::by_role_label(&ui, SemanticsRole::ColumnHeader, "Export")?;
        let _ = ui.tree.scroll_into_view(ui.root, name);
        click_node(&mut gallery, id, &mut ui, name, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let sort_direction =
            |ui: &HostedSurface| ui.tree.semantic_node(name)?.properties?.sort_direction;
        assert_eq!(sort_direction(&ui), Some(SortDirection::Ascending));
        assert_eq!(ui.tree.focused(), Some(name));
        dispatch_gallery_event(&mut gallery, id, &mut ui, gallery_key(KeyCode::Enter));
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(sort_direction(&ui), Some(SortDirection::Descending));

        let clip = ui.tree.parent(name).ok_or("missing name header clip")?;
        let divider = find_node_by_key(&ui.tree, clip, "data_table_resize")
            .ok_or("missing name resize divider")?;
        let width = ui
            .tree
            .bounds(name)
            .ok_or("missing name header bounds")?
            .width;
        let bounds = ui
            .tree
            .visual_bounds(divider)
            .ok_or("missing divider bounds")?;
        let start = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        let end = [start[0] + 24.0, start[1]];
        for (phase, point) in [
            (PointerPhase::Down(PointerButton::Primary), start),
            (PointerPhase::Move([24.0, 0.0]), end),
            (PointerPhase::Up(PointerButton::Primary), end),
        ] {
            assert!(
                dispatch_gallery_event(
                    &mut gallery,
                    id,
                    &mut ui,
                    phase.at(PointerId::Mouse, point)
                )
                .0
                .consumed
            );
        }
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let resized = ui
            .tree
            .bounds(name)
            .ok_or("missing resized header bounds")?
            .width;
        assert!(
            (resized - width - 24.0).abs() < 0.01,
            "{width} -> {resized}"
        );
        assert_eq!(sort_direction(&ui), Some(SortDirection::Descending));

        let next = verification::by_label(&ui, "Next")?;
        let _ = ui.tree.scroll_into_view(ui.root, next);
        click_node(&mut gallery, id, &mut ui, next, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(
            ui.tree
                .snapshot(SnapshotMode::Public)
                .nodes()
                .iter()
                .any(|node| {
                    ui.tree.text_content(node.id()).map(TextContent::as_str) == Some("Cover.png")
                })
        );
        let name = verification::by_role_label(&ui, SemanticsRole::ColumnHeader, "Export")?;
        let paginated = ui
            .tree
            .bounds(name)
            .ok_or("missing paginated header bounds")?
            .width;
        assert!(
            (paginated - resized).abs() < 0.01,
            "name width changed on Next: {resized} -> {paginated}"
        );
        let grid = verification::required(&ui, "data_grid_viewport")?;
        let tile = verification::required(&ui, "hero-preview")?;
        assert_eq!(ui.tree.parent(tile), Some(grid));
        assert_eq!(
            ui.tree.semantic_node(tile).map(|node| node.role),
            Some(SemanticsRole::Option)
        );
        let _ = ui.tree.scroll_into_view(ui.root, tile);
        click_node(&mut gallery, id, &mut ui, tile, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(ui.tree.pseudo_state(tile).contains(PseudoState::SELECTED));

        let cover = verification::text_node(&ui, "Cover.png")?;
        let dark = ui.tree.style(cover).unwrap().text_color;
        let light = verification::by_label(&ui, "Light")?;
        click_node(&mut gallery, id, &mut ui, light, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(gallery.app.theme, GalleryTheme::Light);
        assert_eq!(verification::text_node(&ui, "Cover.png")?, cover);
        let light = ui.tree.style(cover).unwrap().text_color;
        assert_eq!([dark.a, light.a], [1.0, 1.0]);
        assert_ne!(dark, light);
        select_page(&mut gallery, &mut ui, SCREEN, "Workspace")?;
        verify_staples(&mut gallery, &mut ui, SCREEN)
    }

    #[test]
    fn export_columns_fill_the_viewport_and_survive_layout_changes() -> Result<()> {
        use fret_core::semantics::SemanticsRole;
        use fret_render::Rect;

        fn headers(ui: &HostedSurface) -> Result<[NodeId; 2]> {
            Ok([
                verification::by_role_label(ui, SemanticsRole::ColumnHeader, "Export")?,
                verification::by_role_label(ui, SemanticsRole::ColumnHeader, "State")?,
            ])
        }

        fn bounds(ui: &HostedSurface, node: NodeId) -> Rect {
            ui.tree.visual_bounds(node).expect("visible table node")
        }

        fn check_columns(ui: &HostedSurface, viewport: NodeId) -> Result<[Rect; 2]> {
            let columns = headers(ui)?.map(|node| bounds(ui, node));
            let mut physical = columns;
            physical.sort_by(|a, b| a.x.total_cmp(&b.x));
            let viewport = bounds(ui, viewport);
            close(physical[0].x, viewport.x);
            close(physical[0].x + physical[0].width, physical[1].x);
            close(
                physical[1].x + physical[1].width,
                viewport.x + viewport.width,
            );
            assert!(columns.iter().all(|column| column.width >= 96.0));
            Ok(columns)
        }

        #[track_caller]
        fn close(actual: f32, expected: f32) {
            assert!((actual - expected).abs() < 0.02, "{actual} != {expected}");
        }

        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        select_page(&mut gallery, &mut ui, SCREEN, "Collections")?;
        let viewport = verification::required(&ui, "data_table_viewport")?;
        let export = headers(&ui)?[0];
        let _ = ui.tree.scroll_into_view(ui.root, export);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;

        let drag =
            |gallery: &mut HeadlessGallery, ui: &mut HostedSurface, node, end_x| -> Result<()> {
                let rect = bounds(ui, node);
                let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
                let end = [end_x, start[1]];
                for (phase, point) in [
                    (PointerPhase::Down(PointerButton::Primary), start),
                    (PointerPhase::Move([end_x - start[0], 0.0]), end),
                    (PointerPhase::Up(PointerButton::Primary), end),
                ] {
                    dispatch_gallery_event(gallery, id, ui, phase.at(PointerId::Mouse, point));
                    step_headless(gallery, id, ui, SCREEN)?;
                    check_columns(ui, viewport)?;
                }
                Ok(())
            };
        let divider = |ui: &HostedSurface| {
            find_node_by_key(
                &ui.tree,
                ui.tree.parent(export).unwrap(),
                "data_table_resize",
            )
            .unwrap()
        };
        let area = bounds(&ui, viewport);
        let handle = bounds(&ui, divider(&ui));
        let start = [
            handle.x + handle.width * 0.5,
            handle.y + handle.height * 0.5,
        ];
        let primary = PointerButton::Primary;
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            PointerPhase::Down(primary).at(PointerId::Mouse, start),
        );
        let left = [area.x - 80.0, start[1]];
        let right = [area.x + area.width + 80.0, start[1]];
        let mut previous = start;
        for (end, size) in [(left, 96.0), (right, area.width - 96.0)] {
            dispatch_gallery_event(
                &mut gallery,
                id,
                &mut ui,
                PointerPhase::Move([end[0] - previous[0], 0.0]).at(PointerId::Mouse, end),
            );
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            close(check_columns(&ui, viewport)?[0].width, size);
            previous = end;
        }
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            PointerPhase::Up(primary).at(PointerId::Mouse, right),
        );
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        close(check_columns(&ui, viewport)?[0].width, area.width - 96.0);

        let narrow = UiSurface::Offscreen {
            width: 920.0,
            height: WINDOW_SIZE[1] as f32,
            scale_factor: 1.0,
        };
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        let clamped = check_columns(&ui, viewport)?;
        close(clamped[1].width, 96.0);
        let narrow_area = bounds(&ui, viewport);
        let handle = bounds(&ui, divider(&ui));
        let start = [
            handle.x + handle.width * 0.5,
            handle.y + handle.height * 0.5,
        ];
        let end = [narrow_area.x + narrow_area.width * 0.5, start[1]];
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            PointerPhase::Down(primary).at(PointerId::Mouse, start),
        );
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            PointerPhase::Move([end[0] - start[0], 0.0]).at(PointerId::Mouse, end),
        );
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        assert!(check_columns(&ui, viewport)?[0].width < clamped[0].width);
        dispatch_gallery_event(&mut gallery, id, &mut ui, gallery_key(KeyCode::Escape));
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        assert_eq!(check_columns(&ui, viewport)?, clamped);
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            PointerPhase::Up(primary).at(PointerId::Mouse, end),
        );
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        assert_eq!(check_columns(&ui, viewport)?, clamped);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        close(check_columns(&ui, viewport)?[0].width, area.width - 96.0);

        let handle = divider(&ui);
        for _ in 0..2 {
            click_node(&mut gallery, id, &mut ui, handle, SCREEN)?;
        }
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let [export_box, _] = check_columns(&ui, viewport)?;
        assert!(
            export_box.width < area.width - 96.0,
            "double-click did not fit Export"
        );

        let state = headers(&ui)?[1];
        drag(&mut gallery, &mut ui, state, area.x + 2.0)?;
        let [export_box, state_box] = check_columns(&ui, viewport)?;
        assert!(state_box.x < export_box.x);
        drag(&mut gallery, &mut ui, export, area.x - 2.0)?;
        assert_eq!(check_columns(&ui, viewport)?, [export_box, state_box]);

        // Choose an interior split for a resize where both proportional widths fit.
        let state_divider = find_node_by_key(
            &ui.tree,
            ui.tree.parent(state).unwrap(),
            "data_table_resize",
        )
        .ok_or("missing State resize divider")?;
        drag(
            &mut gallery,
            &mut ui,
            state_divider,
            area.x + area.width * 0.6,
        )?;
        let [export_box, state_box] = check_columns(&ui, viewport)?;
        assert!(state_box.width > export_box.width && state_box.x < export_box.x);
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        let [export_narrow, state_narrow] = check_columns(&ui, viewport)?;
        assert!(state_narrow.x < export_narrow.x);
        let width = bounds(&ui, viewport).width;
        assert!(width < area.width, "{} -> {width}", area.width);
        close(export_narrow.width, width * export_box.width / area.width);
        close(state_narrow.width, width * state_box.width / area.width);

        gallery.app.rtl = true;
        gallery.app.theme = GalleryTheme::Light;
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        let [export_rtl, state_rtl] = check_columns(&ui, viewport)?;
        assert!(export_rtl.x < state_rtl.x);
        close(export_rtl.width, export_narrow.width);
        close(state_rtl.width, state_narrow.width);
        let next = verification::by_label(&ui, "Next")?;
        let _ = ui.tree.scroll_into_view(ui.root, next);
        click_node(&mut gallery, id, &mut ui, next, narrow)?;
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        verification::text_node(&ui, "Cover.png")?;
        let [export_next, state_next] = check_columns(&ui, viewport)?;
        assert!(export_next.x < state_next.x);
        close(export_next.width, export_rtl.width);
        close(state_next.width, state_rtl.width);
        Ok(())
    }

    #[test]
    fn export_header_reorder_checks_both_axes_in_ltr_and_rtl() -> Result<()> {
        use fret_core::semantics::SemanticsRole;

        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        select_page(&mut gallery, &mut ui, SCREEN, "Collections")?;
        let headings = [
            verification::by_role_label(&ui, SemanticsRole::ColumnHeader, "Export")?,
            verification::by_role_label(&ui, SemanticsRole::ColumnHeader, "State")?,
        ];
        let header = verification::required(&ui, "data_table_columns")?;
        let table = verification::required(&ui, "data_table")?;
        let _ = ui.tree.scroll_into_view(ui.root, header);
        let bounds = |ui: &HostedSurface, node| ui.tree.visual_bounds(node).unwrap();
        let drag = |gallery: &mut HeadlessGallery,
                    ui: &mut HostedSurface,
                    node,
                    end: [f32; 2]|
         -> Result<()> {
            let rect = bounds(ui, node);
            let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
            for (phase, point) in [
                (PointerPhase::Down(PointerButton::Primary), start),
                (
                    PointerPhase::Move([end[0] - start[0], end[1] - start[1]]),
                    end,
                ),
                (PointerPhase::Up(PointerButton::Primary), end),
            ] {
                dispatch_gallery_event(gallery, id, ui, phase.at(PointerId::Mouse, point));
                step_headless(gallery, id, ui, SCREEN)?;
            }
            Ok(())
        };
        for rtl in [false, true] {
            gallery.app.rtl = rtl;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            let area = bounds(&ui, header);
            let table = bounds(&ui, table);
            let mid_y = area.y + area.height * 0.5;
            let mut physical = headings;
            physical.sort_by(|&a, &b| bounds(&ui, a).x.total_cmp(&bounds(&ui, b).x));
            assert_eq!(physical[usize::from(rtl)], headings[0]);

            for (inside_x, outside_x) in [
                (area.x + 2.0, area.x - 2.0),
                (area.x + area.width - 2.0, area.x + area.width + 2.0),
            ] {
                let source = physical[1];
                let before = headings.map(|node| bounds(&ui, node));
                for end in [
                    [inside_x, area.y - 2.0],
                    [inside_x, table.y + table.height + 2.0],
                    [outside_x, mid_y],
                ] {
                    drag(&mut gallery, &mut ui, source, end)?;
                    assert_eq!(
                        headings.map(|node| bounds(&ui, node)),
                        before,
                        "rtl={rtl}, {end:?}"
                    );
                }
                drag(&mut gallery, &mut ui, source, [inside_x, mid_y])?;
                if inside_x < area.x + area.width * 0.5 {
                    assert!(bounds(&ui, physical[1]).x < bounds(&ui, physical[0]).x);
                } else {
                    assert!(bounds(&ui, physical[0]).x < bounds(&ui, physical[1]).x);
                }
            }
        }
        Ok(())
    }

    fn activate_preview_asset(
        gallery: &mut HeadlessGallery,
        id: SurfaceId,
        ui: &mut HostedSurface,
        tile: NodeId,
    ) -> Result<()> {
        use accesskit::{Action, ActionRequest, TreeId};
        use fret_a11y::{Accessibility, GraftTarget};

        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let _ = bridge.update(
            &ui.tree,
            ui.root,
            &mut gallery.text_cache,
            GraftTarget::new(TreeId::ROOT, 1.0),
        );
        assert!(
            ui.accessibility_action(
                id,
                &mut *gallery.app,
                &bridge,
                ActionRequest {
                    action: Action::Click,
                    target_tree: TreeId::ROOT,
                    target_node: bridge
                        .published_id(tile)
                        .ok_or("missing AccessKit grid option")?,
                    data: None,
                }
            )
        );
        Ok(())
    }

    #[test]
    fn preview_asset_accesskit_activation_reveals_the_clipped_last_row() -> Result<()> {
        // Keep the preview grid at two columns so the last row starts offscreen.
        let narrow = UiSurface::Offscreen {
            width: 800.0,
            height: WINDOW_SIZE[1] as f32,
            scale_factor: 1.0,
        };
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        select_page(&mut gallery, &mut ui, narrow, "Collections")?;
        let grid = verification::required(&ui, "data_grid_viewport")?;
        let depth = verification::required(&ui, "depth-preview")?;
        let viewport = ui.tree.visual_bounds(grid).unwrap();
        let before = ui.tree.visual_bounds(depth).unwrap();
        assert!(
            // The independently accumulated edges can round one ULP apart.
            before.y.next_up() >= viewport.y + viewport.height,
            "{before:?}, {viewport:?}"
        );

        activate_preview_asset(&mut gallery, id, &mut ui, depth)?;
        step_headless(&mut gallery, id, &mut ui, narrow)?;
        let depth = verification::required(&ui, "depth-preview")?;
        let revealed = ui.tree.visual_bounds(depth).unwrap();
        assert!(
            revealed.y >= viewport.y
                && revealed.y + revealed.height <= viewport.y + viewport.height
        );
        let center = [
            revealed.x + revealed.width * 0.5,
            revealed.y + revealed.height * 0.5,
        ];
        assert_eq!(ui.tree.inspect_hit_test(ui.root, center), Some(depth));
        assert!(ui.tree.pseudo_state(depth).contains(PseudoState::SELECTED));
        assert_eq!(ui.tree.focused(), Some(grid));
        assert_eq!(
            ui.tree
                .semantic_node(grid)
                .and_then(|node| node.active_descendant),
            Some(depth)
        );
        Ok(())
    }

    #[test]
    fn preview_asset_selection_agrees_across_pointer_keyboard_and_accesskit() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        select_page(&mut gallery, &mut ui, SCREEN, "Collections")?;
        let grid = verification::required(&ui, "data_grid_viewport")?;
        let hero = verification::required(&ui, "hero-preview")?;
        let detail = verification::required(&ui, "detail-preview")?;
        for input in ["pointer", "keyboard", "AccessKit"] {
            let _ = ui.tree.scroll_into_view(ui.root, hero);
            click_node(&mut gallery, id, &mut ui, hero, SCREEN)?;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            assert!(ui.tree.pseudo_state(hero).contains(PseudoState::SELECTED));
            match input {
                "pointer" => {
                    click_node(&mut gallery, id, &mut ui, detail, SCREEN)?;
                }
                "keyboard" => {
                    let event = gallery_key(KeyCode::Arrow(fret_core::NavDirection::Right));
                    assert!(
                        dispatch_gallery_event(&mut gallery, id, &mut ui, event)
                            .0
                            .consumed
                    );
                    assert!(
                        dispatch_gallery_event(
                            &mut gallery,
                            id,
                            &mut ui,
                            gallery_key(KeyCode::Space)
                        )
                        .0
                        .consumed
                    );
                }
                _ => {
                    ui.tree.set_focus(None);
                    activate_preview_asset(&mut gallery, id, &mut ui, detail)?;
                }
            }
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            assert_eq!(ui.tree.focused(), Some(grid), "{input}");
            assert_eq!(
                ui.tree
                    .semantic_node(grid)
                    .and_then(|node| node.active_descendant),
                Some(detail),
                "{input}"
            );
            for (key, _) in collections::PREVIEWS {
                let tile = verification::required(&ui, key)?;
                assert_eq!(
                    ui.tree.pseudo_state(tile).contains(PseudoState::SELECTED),
                    tile == detail,
                    "{input}: {key}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn story_surfaces_are_monotonic_and_disjoint_from_the_showcases_and_catalog() {
        let mut ids = BTreeSet::from([APP_SURFACE, STUDIO_SURFACE, DUAL_SURFACE, CATALOG_SURFACE]);
        assert_eq!(ids.len(), 4);
        assert_eq!(CATALOG_SURFACE, SurfaceId::ROOT);
        let mut last = DUAL_SURFACE;
        for index in 0..256 {
            let id = story_surface_id(index).unwrap();
            assert_eq!(id.0, last.0 + 1);
            assert!(ids.insert(id));
            last = id;
        }
        assert_eq!(ids.len(), 260);
    }

    #[test]
    fn gallery_apply_settings_twice_fans_out_on_hover_and_dismisses_back_toast() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        let _ = dispatch_gallery_event(&mut gallery, id, &mut ui, InputEvent::WindowFocus(true));
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let apply = verification::by_label(&ui, "Apply settings")?;
        click_node(&mut gallery, id, &mut ui, apply, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        click_node(&mut gallery, id, &mut ui, apply, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let viewport = gallery.app.toast_viewport.unwrap();
        let entries: Vec<_> = ui
            .controls
            .toast_presentations(viewport)
            .map(|entry| (entry.id(), entry.node().unwrap(), entry.interactive()))
            .collect();
        assert_eq!(
            entries.len(),
            2,
            "two Apply settings clicks push two toasts"
        );
        assert!(
            entries[0].2,
            "front card must be interactive when collapsed"
        );
        assert!(
            !entries[1].2,
            "back card must stay inert while collapsed and tucked behind front"
        );
        let front_rect = ui
            .tree
            .visual_bounds(entries[0].1)
            .ok_or("missing front toast bounds")?;
        let hover_pt = [
            front_rect.x + front_rect.width * 0.5,
            front_rect.y + front_rect.height * 0.5,
        ];
        // Hover the collapsed stack -> Sonner fans out and makes the back card interactive.
        let _ = dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            PointerPhase::Move([1.0, 0.0]).at(PointerId::Mouse, hover_pt),
        );
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let fanned: Vec<_> = ui
            .controls
            .toast_presentations(viewport)
            .map(|entry| (entry.id(), entry.node().unwrap(), entry.interactive()))
            .collect();
        assert!(
            fanned[1].2,
            "hovering the collapsed toast stack must fan out and make the upper/back card interactive"
        );
        let back_dismiss =
            verification::descendant_with_label(&ui, fanned[1].1, "Dismiss notification")?;
        click_node(&mut gallery, id, &mut ui, back_dismiss, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let remaining: Vec<_> = ui
            .controls
            .toast_presentations(viewport)
            .map(|entry| entry.id())
            .collect();
        assert_eq!(
            remaining,
            vec![entries[0].0],
            "clicking X on the hovered upper/back notification must dismiss it immediately"
        );
        Ok(())
    }

    #[test]
    fn gallery_toast_deck_promotes_the_next_notification() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let viewport = gallery.app.toast_viewport.unwrap();
        for message in [
            "First notification",
            "Second notification",
            "Third notification",
        ] {
            gallery.app.push_toast(id, &mut ui, message, None);
        }
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let base = &ui.controls;
        assert_eq!(
            base.toast_presentations(viewport)
                .filter(|entry| entry.node().is_some())
                .count(),
            3
        );
        let front = base
            .toast_presentations(viewport)
            .next()
            .unwrap()
            .node()
            .unwrap();
        let dismiss = verification::descendant_with_label(&ui, front, "Dismiss notification")?;
        let bounds = ui
            .tree
            .visual_bounds(dismiss)
            .ok_or("missing dismiss bounds")?;
        let hit = ui.tree.hit_test(
            ui.root,
            [
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            ],
        );
        click_node(&mut gallery, id, &mut ui, dismiss, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let base = &ui.controls;
        assert_eq!(
            base.toast_presentations(viewport).count(),
            2,
            "toast dismiss {dismiss:?} at {bounds:?}, hit {hit:?}"
        );
        assert_eq!(
            base.toast_presentations(viewport)
                .next()
                .unwrap()
                .toast()
                .message(),
            "Second notification"
        );
        Ok(())
    }

    fn outliner_and_row(ui: &HostedSurface, key: u64, label: &str) -> Result<(NodeId, NodeId)> {
        if let Ok(outline) = verification::required(ui, "outline")
            && let Some(control) = ui.controls.control(outline)
            && let Some(view) = ui.controls.tree_view(control)
            && let Some(row) = view.row_node_by_key(&fret_base::RowKey::Uint(key))
        {
            return Ok((outline, row));
        }
        let outline = verification::required(ui, "outline-inline")?;
        let row = ui
            .tree
            .node_ids()
            .find(|&node| {
                ui.tree.semantic_node(node).is_some_and(|s| {
                    s.role == SemanticsRole::Option
                        && s.label
                            .as_deref()
                            .is_some_and(|l| l.eq_ignore_ascii_case(label))
                }) && std::iter::successors(Some(node), |&n| ui.tree.parent(n))
                    .any(|n| n == outline)
            })
            .ok_or_else(|| format!("missing inline outliner row {label:?}"))?;
        Ok((outline, row))
    }

    #[test]
    fn studio_and_dual_outliners_mount_rows_and_commit_host_selection() -> Result<()> {
        let (mut gallery, [_, studio, dual]) = HeadlessGallery::new()?;
        for (id, mut ui) in [studio, dual] {
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            let (_, row) = outliner_and_row(&ui, stories::KEY_LIGHT, "Key light")?;
            click_node(&mut gallery, id, &mut ui, row, SCREEN)?;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            let path = ui.store.find_path("gallery.outliner_selection").unwrap();
            let selected = ui
                .store
                .get(path)
                .and_then(UiValue::as_list)
                .expect("outliner selection list");
            assert!(
                selected.contains(&stories::KEY_LIGHT.into()),
                "expected KEY_LIGHT in outliner selection {selected:?}"
            );
            assert!(ui.tree.pseudo_state(row).contains(PseudoState::SELECTED));
        }
        Ok(())
    }

    #[test]
    fn dual_preview_keeps_the_last_stage_label_while_sync_is_paused() -> Result<()> {
        let (mut gallery, [_, _, (id, mut ui)]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let (_, stage) = outliner_and_row(&ui, 4, "Stage")?;
        click_node(&mut gallery, id, &mut ui, stage, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let preview = |ui: &HostedSurface, text| -> Result<()> {
            let card = verification::required(ui, "workspace-preview")?;
            assert!(
                ui.tree.node_ids().any(|node| ui
                    .tree
                    .text_content(node)
                    .is_some_and(|value| value.as_str() == text)
                    && std::iter::successors(Some(node), |&node| ui.tree.parent(node))
                        .any(|node| node == card)),
                "preview must show {text}"
            );
            Ok(())
        };
        preview(&ui, "Stage")?;
        let sync = verification::by_role_label(&ui, SemanticsRole::Switch, "Live preview sync")?;
        click_node(&mut gallery, id, &mut ui, sync, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let (_, light) = outliner_and_row(&ui, stories::KEY_LIGHT, "Key light")?;
        click_node(&mut gallery, id, &mut ui, light, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(ui.tree.pseudo_state(light).contains(PseudoState::SELECTED));
        preview(&ui, "PREVIEW PAUSED")?;
        preview(&ui, "Stage")?;
        click_node(&mut gallery, id, &mut ui, sync, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        preview(&ui, "Key light")?;
        Ok(())
    }

    #[test]
    fn workspace_asset_tile_captions_stay_inside_their_tiles_at_double_text_scale() -> Result<()> {
        let (mut gallery, id, mut ui) = headless_story("studio.workspace")?;
        gallery.text_scale = 2.0;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        for label in ["Optics", "Key light", "Stage"] {
            let tile = verification::by_label(&ui, label)?;
            assert_eq!(ui.tree.key(tile), Some("tile"));
            let caption = ui
                .tree
                .node_ids()
                .find(|&node| {
                    ui.tree
                        .text_content(node)
                        .is_some_and(|text| text.as_str() == label)
                        && std::iter::successors(ui.tree.parent(node), |&parent| {
                            ui.tree.parent(parent)
                        })
                        .any(|parent| parent == tile)
                })
                .ok_or("missing tile caption")?;
            let tile = ui.tree.visual_bounds(tile).unwrap();
            let caption = ui.tree.visual_bounds(caption).unwrap();
            assert!(
                caption.height >= 24.0 && caption.width > 0.0,
                "{label}: {caption:?}"
            );
            let visible = tile.intersection(caption).unwrap();
            assert!(
                (visible.width - caption.width).abs() < 0.01
                    && (visible.height - caption.height).abs() < 0.01,
                "{label}: {caption:?} in {tile:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn workspace_export_filter_can_be_seen_and_cleared_in_collections() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let search = verification::by_role_label(&ui, SemanticsRole::SearchBox, "Find exports")?;
        replace_text(&mut gallery, id, &mut ui, search, "png")?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        select_page(&mut gallery, &mut ui, SCREEN, "Collections")?;
        let search = verification::by_role_label(&ui, SemanticsRole::SearchBox, "Find exports")?;
        assert_eq!(ui.tree.text_edit(search).unwrap().draft(), "png");
        verification::text_node(&ui, "Review.png")?;
        assert!(verification::text_node(&ui, "Draft.jpeg").is_err());
        let clear = verification::by_label(&ui, "Clear export filter")?;
        click_node(&mut gallery, id, &mut ui, clear, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        verification::text_node(&ui, "Review.png")?;
        verification::text_node(&ui, "Draft.jpeg")?;
        assert!(verification::by_label(&ui, "Clear export filter").is_err());
        Ok(())
    }

    #[test]
    fn gallery_menu_uses_native_check_submenu_and_tooltip_dwell() -> Result<()> {
        use fret_core::behaviors::LayerKind;

        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        select_page(&mut gallery, &mut ui, SCREEN, "Craft")?;
        let tip = verification::by_role_label(&ui, SemanticsRole::Button, "Preview help")?;
        assert_eq!(verification::part(&ui, tip, "trigger")?, tip);
        let _ = ui.tree.scroll_into_view(ui.root, tip);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let bounds = ui
            .tree
            .visual_bounds(tip)
            .ok_or("missing tooltip trigger bounds")?;
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            InputEvent::PointerMove {
                id: fret_core::PointerId::Mouse,
                point: [bounds.x + 8.0, bounds.y + 8.0],
                delta: [0.0; 2],
            },
        );
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(
            !ui.tree
                .surface_layers(ui.root)
                .any(|layer| layer.kind == LayerKind::Tooltip)
        );
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(
            ui.tree
                .surface_layers(ui.root)
                .any(|layer| layer.kind == LayerKind::Tooltip)
        );

        let trigger = verification::by_label(&ui, "Actions")?;
        let _ = ui.tree.scroll_into_view(ui.root, trigger);
        click_node(&mut gallery, id, &mut ui, trigger, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let separator = ui
            .tree
            .snapshot(SnapshotMode::Public)
            .into_nodes()
            .into_iter()
            .find(|node| {
                node.semantics().role == SemanticsRole::Separator
                    && ui.tree.eligibility(node.id()).is_painted()
            })
            .ok_or("missing menu separator")?
            .id();
        assert_eq!(
            ui.tree.semantic_node(separator).map(|node| node.role),
            Some(fret_core::semantics::SemanticsRole::Separator)
        );
        verification::by_role_label(&ui, SemanticsRole::MenuItem, "Duplicate")?;
        let check =
            verification::by_role_label(&ui, SemanticsRole::MenuItemCheckBox, "Include grid")?;
        click_node(&mut gallery, id, &mut ui, check, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(
            ui.tree
                .semantic_flags(check)
                .contains(SemanticsFlags::CHECKED)
        );
        assert_eq!(
            ui.store.get(ui.store.find_path(MENU_SELECTION).unwrap()),
            Some(&3u64.into())
        );
        if ui
            .tree
            .surface_layers(ui.root)
            .all(|layer| layer.kind != LayerKind::Menu)
        {
            click_node(&mut gallery, id, &mut ui, trigger, SCREEN)?;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        }
        let submenu = verification::by_role_label(&ui, SemanticsRole::MenuItem, "Export")?;
        click_node(&mut gallery, id, &mut ui, submenu, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let child = ui
            .tree
            .surface_layers(ui.root)
            .rfind(|layer| layer.kind == LayerKind::Menu)
            .ok_or("missing submenu panel")?
            .root;
        assert_ne!(child, verification::part(&ui, trigger, "content")?);
        assert_eq!(ui.tree.layer_surface(child), Some(ui.root));
        for label in ["PNG", "JPEG"] {
            verification::by_role_label(&ui, SemanticsRole::MenuItem, label)?;
        }
        let choice = verification::descendant_with_label(&ui, child, "PNG")?;
        click_node(&mut gallery, id, &mut ui, choice, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(
            ui.store.get(ui.store.find_path(MENU_SELECTION).unwrap()),
            Some(&5u64.into())
        );
        Ok(())
    }

    #[test]
    fn packaged_password_input_keeps_plaintext_out_of_actions_inspector_accesskit_and_clipboard()
    -> Result<()> {
        use accesskit::{Action, ActionRequest, Role, TreeId};
        use fret_a11y::{Accessibility, GraftTarget};

        const SENTINEL: &str = "ExampleDraftOnly9";
        let source = r#"@fret(1)
            import { PasswordInput } from "@fret_ui/app"
            action submit() = "audit.submit"
            export component PasswordAudit() {
                state password: String = ""
                PasswordInput(value <=> password, label: "Preview password", error: "Password is required", show_submit: true) {
                    on submit => emit submit()
                }
            }
        "#;
        let blueprint = package::compile(
            "password.fret",
            &[("password.fret", source)],
            &[("app", "fret-ui-app")],
            &custom_tags(),
        )?;
        let (mut ui, mut mount) = mount_gallery(
            APP_SURFACE,
            blueprint,
            &custom_tags(),
            "PasswordAudit",
            DataStore::new(),
            EnvironmentScope::Surface,
        )?;
        ui.controls.attach(&mut ui.tree, &mut ui.store, &mount)?;
        let frame = SurfaceFrameInput::new(
            ui.root,
            fret_core::layout::ViewportMetrics::new([320.0, 160.0]),
            1.0,
            0.0,
        );
        let mut text_cache = showcase_fonts(true);
        ui.step(frame, &mut text_cache, [&mut mount])?;
        let input = mount
            .live_nodes()
            .find(|&node| mount.part(node) == Some("input") && ui.tree.text_edit(node).is_some())
            .ok_or("missing password input part")?;
        let submit = mount
            .live_nodes()
            .find(|&node| {
                ui.tree
                    .authored_semantics(node)
                    .and_then(|semantics| semantics.label.as_deref())
                    == Some("Submit")
            })
            .ok_or("missing password submit trigger")?;
        assert!(ui.tree.set_focus_in(ui.root, input));
        let response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            InputEvent::TextCommit(SENTINEL.into()),
            Default::default(),
        );
        assert!(response.consumed);
        assert!(ui.tree.set_text_selection_utf16(input, [0, SENTINEL.len()]));
        assert_eq!(ui.tree.copy_selection(ui.root), None);
        assert_eq!(ui.tree.cut_selection(ui.root, ChangeSource::Keyboard), None);
        assert!(ui.tree.pending_actions().is_empty());
        assert!(ui.store.drain_actions(&mut ui.tree).is_empty());

        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let updates = bridge.update(
            &ui.tree,
            ui.root,
            &mut text_cache,
            GraftTarget::new(TreeId::ROOT, 1.0),
        );
        let published = |id| {
            updates
                .iter()
                .flat_map(|update| &update.nodes)
                .find(|(published, _)| *published == id)
                .map(|(_, node)| node)
        };
        let editor_id = bridge
            .published_id(input)
            .ok_or("missing AccessKit password input")?;
        let editor = published(editor_id).unwrap();
        assert_eq!(editor.role(), Role::PasswordInput);
        assert!(
            editor.children().is_empty()
                && editor.value().is_none()
                && editor.text_selection().is_none()
        );
        let [label] = editor.labelled_by() else {
            return Err("expected one password label".into());
        };
        let [error_alert] = editor.described_by() else {
            return Err("expected one password error alert".into());
        };
        assert_eq!(editor.error_message(), Some(*error_alert));
        let label = published(*label).ok_or("missing public password label")?;
        let alert = published(*error_alert).ok_or("missing password error alert")?;
        assert_eq!(alert.role(), Role::Alert);
        let [error_text] = alert.children() else {
            return Err("expected one password error text inside the alert".into());
        };
        let error = published(*error_text).ok_or("missing public password error")?;
        assert_eq!(label.label().or(label.value()), Some("Preview password"));
        assert_eq!(
            error.label().or(error.value()),
            Some("Password is required")
        );
        assert!(!format!("{updates:?}").contains(SENTINEL));
        let inspector = ui.tree.snapshot(SnapshotMode::Inspector);
        assert!(inspector.nodes().iter().any(|node| node.id() == input));
        assert!(!format!("{inspector:?}").contains(SENTINEL));
        assert!(
            !format!(
                "{:?}",
                ui.store.inspect_paths(usize::MAX).collect::<Vec<_>>()
            )
            .contains(SENTINEL)
        );

        let assert_submit = |ui: &mut HostedSurface, expected_source| -> Result<()> {
            let actions = ui.store.drain_actions(&mut ui.tree);
            assert!(!serde_json::to_string(&actions)?.contains(SENTINEL));
            assert!(
                matches!(actions.as_slice(), [UiAction::Trigger { action, source, payload: None, .. }]
                if *source == expected_source && ui.store.action_interner().resolve(*action) == Some("audit.submit"))
            );
            Ok(())
        };
        let response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            gallery_key(KeyCode::Enter),
            Default::default(),
        );
        assert!(response.consumed);
        assert_submit(&mut ui, input)?;
        assert!(
            ui.accessibility_action(
                APP_SURFACE,
                &mut (),
                &bridge,
                ActionRequest {
                    action: Action::Click,
                    target_tree: TreeId::ROOT,
                    target_node: bridge
                        .published_id(submit)
                        .ok_or("missing AccessKit submit")?,
                    data: None,
                },
            )
        );
        assert_submit(&mut ui, submit)?;
        assert!(
            ui.tree
                .text_edit(input)
                .is_some_and(|draft| draft.draft() == SENTINEL)
        );
        Ok(())
    }

    #[test]
    fn native_palette_updates_shortcuts_and_executes_with_the_original_row_focus() -> Result<()> {
        let (mut gallery, [_, (id, mut ui), _]) = HeadlessGallery::new()?;
        let screen = SCREEN;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        let root = ui.root;
        let mut modifiers = ui.tree.shortcut_platform().primary_modifiers();
        modifiers.shift = true;
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character("p".into()), modifiers),
            repeat: false,
        };
        let open_palette =
            |gallery: &mut HeadlessGallery, ui: &mut HostedSurface, focus| -> Result<()> {
                assert!(ui.tree.set_focus_in(root, focus));
                assert!(!gallery.app.intercept_input(id, ui, &event));
                let mut response = ui.controls.dispatch(
                    &mut ui.tree,
                    &mut ui.store,
                    root,
                    event.clone(),
                    Default::default(),
                );
                assert!(response.consumed);
                let _ = gallery.settle_input(id, ui, Some(&event), &mut response);
                step_headless(gallery, id, ui, screen)
            };

        let base_layers = ui.tree.surface_layers(root).count();
        let clear = verification::by_label(&ui, "Clear")?;
        open_palette(&mut gallery, &mut ui, clear)?;
        let disabled = verification::by_role_label(&ui, SemanticsRole::Option, "Rename")?;
        assert!(
            ui.tree
                .semantic_flags(disabled)
                .contains(SemanticsFlags::DISABLED)
        );
        let panel = palette_panel(&ui).ok_or("missing open command palette")?;
        let close = verification::descendant_with_label(&ui, panel, "Close")?;
        click_node(&mut gallery, id, &mut ui, close, screen)?;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert!(palette_panel(&ui).is_none(), "Close left the palette open");
        assert_eq!(ui.tree.focused(), Some(clear));

        let (outline, row) = outliner_and_row(&ui, stories::CAMERA, "Camera Rig")?;
        click_node(&mut gallery, id, &mut ui, row, screen)?;
        open_palette(&mut gallery, &mut ui, outline)?;
        let context = &gallery.app.palette_contexts[&id].launch;
        assert_eq!(context.surface(), root);
        assert_eq!(context.seat(), fret_core::SeatId::PRIMARY);
        assert_eq!(context.focus(), Some(outline));
        assert_eq!(context.entity(), Some(&stories::CAMERA.into()));
        let search = find_node_by_key(&ui.tree, root, "command_palette_search")
            .ok_or("missing palette search")?;
        assert_eq!(ui.tree.focused(), Some(search));
        let panel = verification::required(&ui, "command_palette_panel")?;
        assert!(matches!(
            ui.tree.layer_placement(panel).map(|layer| layer.target),
            Some(fret_core::behaviors::PlacementTarget::ViewportTop(_))
        ));
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            InputEvent::TextCommit("export".into()),
        );
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert!(verification::by_role_label(&ui, SemanticsRole::Option, "Rename").is_err());
        assert!(ui.tree.set_text_selection_utf16(search, [0, 6]));
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            InputEvent::TextCommit(" REN ".into()),
        );
        step_headless(&mut gallery, id, &mut ui, screen)?;
        let result = verification::by_role_label(&ui, SemanticsRole::Option, "Rename")?;
        let shortcut = ui
            .tree
            .find_by_key(result, "showcase_palette_shortcut")
            .or_else(|| {
                let mount = &gallery.app.mounts[&id];
                ui.tree
                    .children(result)
                    .iter()
                    .copied()
                    .find(|&node| mount.part(node) == Some("shortcut"))
            })
            .ok_or("missing shortcut label")?;
        assert_eq!(
            ui.tree.text_content(shortcut).map(TextContent::as_str),
            Some("F2")
        );

        let rename = ui.store.action_interner_mut().intern(RENAME_ROW);
        assert!(ui.tree.commands_mut().remap(
            rename,
            Some(KeyChord::single(KeyStroke::logical(
                KeyCode::Function(4),
                Default::default()
            )))
        ));
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert_eq!(
            ui.tree.text_content(shortcut).map(TextContent::as_str),
            Some("F4")
        );
        let result = verification::by_role_label(&ui, SemanticsRole::Option, "Rename")?;
        let previous = gallery.app.status.clone();
        click_node(&mut gallery, id, &mut ui, result, screen)?;
        assert_eq!(gallery.app.status, previous);
        assert!(ui.store.has_pending_publication(&ui.tree));
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert_eq!(
            gallery.app.status,
            format!("Rename requested for scene object {}", stories::CAMERA)
        );
        assert!(
            palette_panel(&ui).is_none(),
            "Execute left the palette open"
        );
        assert_eq!(ui.tree.focused(), Some(outline));
        assert_eq!(ui.tree.surface_layers(root).count(), base_layers);
        Ok(())
    }

    #[test]
    fn quality_select_outside_click_on_samples_increase_dismisses_first_then_steps() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        let screen = SCREEN;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        select_page(&mut gallery, &mut ui, screen, "Workspace")?;

        let samples_path = gallery
            .app
            .local_path(id, &ui, "samples")
            .ok_or("missing gallery samples binding")?;
        assert_eq!(ui.store.get(samples_path), Some(&UiValue::F64(8.0)));

        let trigger = verification::by_role_label(&ui, SemanticsRole::ComboBox, "Quality")?;
        click_node(&mut gallery, id, &mut ui, trigger, screen)?;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert_eq!(
            ui.tree
                .surface_layers(ui.root)
                .filter(|layer| layer.kind == fret_core::behaviors::LayerKind::Popover)
                .count(),
            1,
            "Quality select dropdown must be open before clicking Samples +"
        );

        let increase = verification::by_label(&ui, "Increase value")?;
        // 1st click outside an open Select closes the dropdown and swallows activation.
        click_node(&mut gallery, id, &mut ui, increase, screen)?;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert_eq!(
            ui.tree
                .surface_layers(ui.root)
                .filter(|layer| layer.kind == fret_core::behaviors::LayerKind::Popover)
                .count(),
            0,
            "first outside click on Samples + must close the Quality dropdown"
        );
        assert_eq!(
            ui.store.get(samples_path),
            Some(&UiValue::F64(8.0)),
            "first outside click must be swallowed by the open Select dropdown"
        );

        // 2nd click now steps Samples cleanly.
        click_node(&mut gallery, id, &mut ui, increase, screen)?;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        assert_eq!(
            ui.store.get(samples_path),
            Some(&UiValue::F64(9.0)),
            "second click on Samples + must increment Samples once the dropdown is closed"
        );
        Ok(())
    }

    #[test]
    fn quality_select_updates_value_label_on_immediate_next_frame_without_stall() -> Result<()> {
        let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
        let screen = SCREEN;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        select_page(&mut gallery, &mut ui, screen, "Workspace")?;

        let trigger = verification::by_role_label(&ui, SemanticsRole::ComboBox, "Quality")?;
        let value_label = find_node_by_key(&ui.tree, trigger, "select_value")
            .ok_or("missing select_value inside Quality trigger")?;
        assert_eq!(
            ui.tree
                .text_content(value_label)
                .map(|t| t.as_str().to_owned()),
            Some("Balanced".to_owned())
        );

        let rect = ui.tree.visual_bounds(trigger).ok_or("trigger bounds")?;
        let trigger_pt = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        let run_turn = |gallery: &mut HeadlessGallery,
                        ui: &mut HostedSurface,
                        event: InputEvent|
         -> Result<bool> {
            let (input, env) = headless_frame_input(ui.root, screen, gallery.text_scale);
            prepare_headless_frame(&mut gallery.app, id, ui, input, env);
            ui.prepare_input_layout(
                id,
                &event,
                input,
                &mut gallery.text_cache,
                gallery.app.as_mut(),
            )?;
            let _ = dispatch_gallery_event(gallery, id, ui, event);
            Ok(fret_host::driver_core::redraw_after_input(&ui.tree, false))
        };

        let mut now = Instant::now();
        let _ = run_turn(
            &mut gallery,
            &mut ui,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, trigger_pt),
        )?;
        let open_redraw = run_turn(
            &mut gallery,
            &mut ui,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, trigger_pt),
        )?;
        assert!(
            open_redraw,
            "clicking Quality trigger must request immediate redraw"
        );
        for dt_ms in [0u64, 200] {
            now += Duration::from_millis(dt_ms);
            let (mut input, env) = headless_frame_input(ui.root, screen, gallery.text_scale);
            input.delta_seconds = (dt_ms as f32) / 1000.0;
            prepare_headless_frame(&mut gallery.app, id, &mut ui, input, env);
            let _ = ui.step_with_app_at(
                id,
                input,
                now,
                &mut gallery.text_cache,
                gallery.app.as_mut(),
            )?;
        }

        let high = verification::by_role_label(&ui, SemanticsRole::Option, "High")?;
        let hrect = ui.tree.visual_bounds(high).ok_or("high bounds")?;
        let high_pt = [hrect.x + hrect.width * 0.5, hrect.y + hrect.height * 0.5];

        // Split-frame scenario (P2-12): present Move and Down FIRST so their own dirty visuals
        // are completely flushed, then dispatch PointerUp ALONE and verify Up independently
        // triggers immediate presentation on Frame 0 (0ms)!
        let _ = run_turn(
            &mut gallery,
            &mut ui,
            PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, high_pt),
        )?;
        let (input, env) = headless_frame_input(ui.root, screen, gallery.text_scale);
        prepare_headless_frame(&mut gallery.app, id, &mut ui, input, env);
        let _ = ui.step_with_app_at(
            id,
            input,
            now,
            &mut gallery.text_cache,
            gallery.app.as_mut(),
        )?;

        let _ = run_turn(
            &mut gallery,
            &mut ui,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, high_pt),
        )?;
        let (input, env) = headless_frame_input(ui.root, screen, gallery.text_scale);
        prepare_headless_frame(&mut gallery.app, id, &mut ui, input, env);
        let _ = ui.step_with_app_at(
            id,
            input,
            now,
            &mut gallery.text_cache,
            gallery.app.as_mut(),
        )?;

        let select_redraw = run_turn(
            &mut gallery,
            &mut ui,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, high_pt),
        )?;
        assert!(
            select_redraw,
            "standalone PointerUp selecting High option must independently request an immediate redraw"
        );
        // Frame 0 (0ms elapsed): value_label MUST already display "High" without waiting for popup exit or mouse move!
        let (input, env) = headless_frame_input(ui.root, screen, gallery.text_scale);
        prepare_headless_frame(&mut gallery.app, id, &mut ui, input, env);
        let frame0 = ui.step_with_app_at(
            id,
            input,
            now,
            &mut gallery.text_cache,
            gallery.app.as_mut(),
        )?;
        assert!(
            frame0.repainted(),
            "frame 0 after option select must repaint"
        );
        assert_eq!(
            ui.tree
                .text_content(value_label)
                .map(|t| t.as_str().to_owned()),
            Some("High".to_owned()),
            "Quality trigger value_label must update to High immediately on Frame 0 (0ms)"
        );
        Ok(())
    }

    #[test]
    fn interactive_bootstrap_mounts_stories_lazily_on_first_navigation() -> Result<()> {
        let lazy_start = Instant::now();
        let (host, mut app, story_count) = build_app_host(false)?;
        let lazy_elapsed = lazy_start.elapsed();
        let mut session = host.into_session()?;
        let post_bootstrap = Instant::now();
        assert!(story_count > 0, "expected discovered stories");
        assert_eq!(
            app.mounts.len(),
            4,
            "interactive bootstrap must mount only App, Studio, Dual, and Catalog upfront"
        );
        assert_eq!(
            app.pending_stories.len(),
            story_count,
            "all individual stories must start pending for lazy compilation"
        );
        assert_eq!(app.story_surfaces.len(), story_count);

        // Pick a real registered story from the real HostSession built by build_app_host(false).
        let (&story_id, story) = app
            .pending_stories
            .iter()
            .next()
            .ok_or("missing pending story")?;
        let story_name = story.header.id.clone();

        // Placeholder surface registered in session must already carry a valid live root occupant
        // so native InputFence::capture can never reject a pre-materialization surface (P2-9).
        {
            let placeholder = session
                .surface(story_id)
                .ok_or("story not registered in HostSession")?;
            assert!(
                placeholder.tree.occupant_id(placeholder.root).is_some(),
                "placeholder surface must hold a live root occupant"
            );
        }

        // 1. Atomic failure recovery (P1-3): inject a compile failure on first navigation attempt.
        app.fail_next_story_compile = Some(story_name.clone());
        let _ = session.prepare_show(app.as_mut(), story_id)?;
        assert!(
            app.pending_stories.contains_key(&story_id),
            "failed lazy compile must retain pending_stories entry for retry"
        );
        assert!(
            !app.mounts.contains_key(&story_id),
            "failed lazy compile must not install a partial mount"
        );
        assert!(
            app.errors
                .iter()
                .any(|err| err.contains("injected compile failure")),
            "failed lazy compile must report through unified on_error channel"
        );

        // 2. Configure non-default Light + RTL + reduced_motion + font_scale + separate DPI/logical scale (P2-8),
        //    and advance wall clock by 5 seconds before first successful navigation to verify clock preservation (P1-4)!
        app.theme = GalleryTheme::Light;
        app.rtl = true;
        let mount_start = Instant::now();
        let _ = session.prepare_show(app.as_mut(), story_id)?;
        let first_mount = mount_start.elapsed();
        assert!(app.mounts.contains_key(&story_id));
        assert_eq!(app.pending_stories.len(), story_count - 1);

        // Revisit must be a zero-work cache hit.
        let root_after_first = session.surface(story_id).unwrap().root;
        let _ = session.prepare_show(app.as_mut(), story_id)?;
        assert_eq!(
            session.surface(story_id).unwrap().root,
            root_after_first,
            "revisiting a mounted story must reuse the cached surface without remounting"
        );

        // Drive frame 1 with delayed clock (+5s after bootstrap!) and full environment preferences
        // (Light, RTL, reduced_motion, reduced_transparency, text_scale_factor, distinct DPI vs logical scale).
        let mut text = showcase_fonts(true);
        let ui = session.surface_mut(story_id).unwrap();
        let mut prefs = fret_host::HostEnvironment::default();
        prefs.reduced_motion = true;
        prefs.reduced_transparency = true;
        prefs.text_scale_factor = 1.3;
        app.environment(story_id, &mut prefs);
        assert_eq!(prefs.theme, Some(Theme::Light));
        assert_eq!(prefs.locale.as_deref(), Some("ar"));
        let (mut frame_input, base_env) =
            headless_frame_input(ui.root, SCREEN, prefs.text_scale_factor);
        let mut surface_env = SurfaceEnvironment::new(base_env.viewport, 2.0, 2.5)
            .with_font_scale(prefs.text_scale_factor);
        surface_env.color_scheme = Some(ColorScheme::Light);
        surface_env.high_contrast = prefs.high_contrast;
        surface_env.reduced_motion = Some(prefs.reduced_motion);
        surface_env.reduced_transparency = prefs.reduced_transparency;
        frame_input.viewport = surface_env.viewport;
        prepare_headless_frame(app.as_mut(), story_id, ui, frame_input, surface_env);
        ui.tree.set_reduced_motion(prefs.reduced_motion);
        let delayed_now = post_bootstrap + Duration::from_secs(5);
        let result =
            ui.step_with_app_at(story_id, frame_input, delayed_now, &mut text, app.as_mut())?;
        assert!(
            result.repainted(),
            "lazily mounted story must paint on frame 1"
        );
        assert!(
            !ui.draw_list().commands().is_empty(),
            "lazily mounted story must emit draw commands on frame 1"
        );
        assert!(
            ui.tree.reduced_motion(),
            "first visible frame of lazily mounted story must preserve reduced_motion preference"
        );
        assert_eq!(
            ui.tree.resolved_layout_direction(ui.root),
            fret_core::layout::Direction::Rtl,
            "first visible frame of lazily mounted story must preserve RTL direction"
        );
        // Clock continuity check (P1-4): advancing by +16ms after delayed first frame must preserve
        // the original SurfaceClock origin (>= 5s elapsed) and advance by ~16ms without stalling!
        let t1 = ui.tree.frame_monotonic_ns();
        assert!(
            t1 >= 5_000_000_000,
            "delayed first frame must preserve pre-materialization SurfaceClock origin (t1={t1}ns)"
        );
        frame_input.delta_seconds = 0.016;
        let _ = ui.step_with_app_at(
            story_id,
            frame_input,
            delayed_now + Duration::from_millis(16),
            &mut text,
            app.as_mut(),
        )?;
        let t2 = ui.tree.frame_monotonic_ns();
        assert!(
            t2 >= t1 + 15_000_000,
            "monotonic frame clock must advance smoothly after delayed lazy mount (t1={t1}, t2={t2})"
        );
        eprintln!(
            "gallery lazy bootstrap ({story_count} pending stories): {:?}, first lazy mount ({story_name}): {:?}",
            lazy_elapsed, first_mount
        );
        Ok(())
    }

    #[test]
    fn catalog_index_and_all_story_shells_compile_without_errors() -> Result<()> {
        let catalog = StoryCatalog::discover()?;
        assert!(
            catalog.iter().next().is_some(),
            "expected at least one discovered gallery story"
        );
        let blueprints = compile_catalog(&catalog)?;
        assert_eq!(blueprints.stories.len(), catalog.iter().count());
        Ok(())
    }

    #[test]
    fn flagship_bento_overview_and_collapsible_sidebar_work_dynamically() -> Result<()> {
        let (mut gallery, _) = HeadlessGallery::new()?;
        let catalog = StoryCatalog::discover()?;
        let total = catalog.iter().count();
        assert!(total > 0);
        let (catalog_id, mut ui) =
            mount_catalog_index(&mut gallery.app, &catalog, compile_catalog_index(&catalog)?)?;
        step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
        let root_before = ui.root;
        verification::required(&ui, "bento_overview_wall")?;
        let sidebar = verification::required(&ui, "sidebar")?;
        let expanded_w = ui
            .tree
            .bounds(sidebar)
            .ok_or("missing sidebar bounds")?
            .width;
        assert!(
            expanded_w >= 180.0,
            "expected expanded sidebar, got {expanded_w}"
        );

        let toggle = verification::required(&ui, "sidebar_trigger")?;
        click_node(&mut gallery, catalog_id, &mut ui, toggle, SCREEN)?;
        step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
        let collapsed_w = ui
            .tree
            .bounds(sidebar)
            .ok_or("missing collapsed bounds")?
            .width;
        assert!(
            collapsed_w < expanded_w * 0.5,
            "sidebar should collapse to icon rail ({collapsed_w} vs {expanded_w})"
        );
        assert_eq!(ui.root, root_before, "sidebar collapse must not remount");

        // Re-expand and switch to All Stories category dynamically.
        click_node(&mut gallery, catalog_id, &mut ui, toggle, SCREEN)?;
        step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
        let all_btn = verification::by_label(&ui, &format!("All Stories ({total})"))?;
        click_node(&mut gallery, catalog_id, &mut ui, all_btn, SCREEN)?;
        step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
        assert!(verification::required(&ui, "bento_overview_wall").is_err());
        let back_btn = verification::by_label(&ui, "Back to Bento Overview")?;
        click_node(&mut gallery, catalog_id, &mut ui, back_btn, SCREEN)?;
        step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
        verification::required(&ui, "bento_overview_wall")?;
        assert!(gallery.app.errors.is_empty(), "{:?}", gallery.app.errors);
        Ok(())
    }

    #[test]
    fn live_customizer_switches_theme_density_and_scale_without_remount() -> Result<()> {
        let (
            mut gallery,
            [
                (id, mut ui),
                (studio_id, mut studio_ui),
                (dual_id, mut dual_ui),
            ],
        ) = HeadlessGallery::new()?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        step_headless(&mut gallery, studio_id, &mut studio_ui, SCREEN)?;
        step_headless(&mut gallery, dual_id, &mut dual_ui, SCREEN)?;
        let root_before = ui.root;
        let studio_root_before = studio_ui.root;
        let dual_root_before = dual_ui.root;

        let trigger = verification::by_label(&ui, "Customize")?;
        click_node(&mut gallery, id, &mut ui, trigger, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(ui.tree.layers().paint_order().count(), 1);

        let pine = verification::by_label(&ui, "Pine")?;
        click_node(&mut gallery, id, &mut ui, pine, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(gallery.app.theme, GalleryTheme::Pine);

        let compact = verification::by_label(&ui, "Compact")?;
        click_node(&mut gallery, id, &mut ui, compact, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(gallery.app.density, GalleryDensity::Compact);

        // Verify cross-surface density propagation into Studio and Dual without remount (P1-6).
        step_headless(&mut gallery, studio_id, &mut studio_ui, SCREEN)?;
        step_headless(&mut gallery, dual_id, &mut dual_ui, SCREEN)?;
        for (label, surface_ui) in [("studio", &studio_ui), ("dual", &dual_ui)] {
            let density_path = surface_ui
                .store
                .find_path("showcase.density")
                .ok_or("missing showcase.density")?;
            assert_eq!(
                surface_ui.store.get(density_path).and_then(UiValue::as_str),
                Some("compact"),
                "{label} surface must reflect Compact density from shared store"
            );
        }
        let studio_bar = verification::required(&studio_ui, "studio_density_bar")?;
        let studio_compact_btn =
            verification::descendant_with_label(&studio_ui, studio_bar, "Compact")?;
        assert!(
            studio_ui
                .tree
                .pseudo_state(studio_compact_btn)
                .contains(fret_core::PseudoState::SELECTED),
            "Studio density bar must stay synced with live customizer density"
        );
        let studio_comfy_btn =
            verification::descendant_with_label(&studio_ui, studio_bar, "Comfortable")?;
        click_node(
            &mut gallery,
            studio_id,
            &mut studio_ui,
            studio_comfy_btn,
            SCREEN,
        )?;
        step_headless(&mut gallery, studio_id, &mut studio_ui, SCREEN)?;
        assert_eq!(gallery.app.density, GalleryDensity::Comfortable);
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let app_density = ui
            .store
            .find_path("showcase.density")
            .and_then(|p| ui.store.get(p))
            .and_then(UiValue::as_str);
        assert_eq!(app_density, Some("comfortable"));

        let scale_btn = verification::by_label(&ui, "1.5×")?;
        click_node(&mut gallery, id, &mut ui, scale_btn, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(gallery.app.text_scale_override, Some(1.5));
        assert_eq!(ui.root, root_before, "customizer changes must not remount");
        assert_eq!(
            studio_ui.root, studio_root_before,
            "studio density sync must not remount"
        );
        assert_eq!(
            dual_ui.root, dual_root_before,
            "dual density sync must not remount"
        );
        assert!(gallery.app.errors.is_empty(), "{:?}", gallery.app.errors);
        Ok(())
    }

    #[test]
    fn story_inspector_switches_preview_code_and_perf_hud_tabs() -> Result<()> {
        let (mut gallery, id, mut ui) = headless_story("app.workspace")?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let root_before = ui.root;

        let inspector =
            verification::by_role_label(&ui, SemanticsRole::RadioGroup, "Story inspector")?;
        let code_tab = verification::descendant_with_label(&ui, inspector, "Code")?;
        click_node(&mut gallery, id, &mut ui, code_tab, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;

        code::verify_code_view(&mut gallery, id, &ui)?;

        let copy_btn = verification::by_label(&ui, "Copy source")?;
        click_node(&mut gallery, id, &mut ui, copy_btn, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(
            gallery.app.status.contains("story source")
                || gallery.app.status.contains("Story source"),
            "unexpected status {:?}",
            gallery.app.status
        );

        let perf_tab = verification::descendant_with_label(&ui, inspector, "Perf HUD")?;
        click_node(&mut gallery, id, &mut ui, perf_tab, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        verification::required(&ui, "story_perf_panel")?;
        assert!(!gallery.app.editors.contains_key(&id));
        let cmds_path = ui
            .store
            .find_path("showcase.perf.cmds")
            .ok_or("missing showcase.perf.cmds")?;
        let cmds = ui
            .store
            .get(cmds_path)
            .and_then(UiValue::as_str)
            .unwrap_or_default();
        assert!(
            cmds.parse::<usize>().is_ok_and(|n| n > 0),
            "expected positive draw command count in Perf HUD, got {cmds:?}"
        );
        assert_eq!(ui.root, root_before, "inspector tabs must not remount");
        Ok(())
    }

    #[test]
    fn gallery_starts_on_overview_and_snaps_theme_across_studio_to_overview_on_frame_zero()
    -> Result<()> {
        let (host, mut app, _) = build_app_host(false)?;
        let mut session = host.into_session()?;
        let mut text = showcase_fonts(true);

        // Default startup surface (`SurfaceId::ROOT`) must be Overview (`CATALOG_SURFACE`).
        assert_eq!(CATALOG_SURFACE, SurfaceId::ROOT);
        {
            let root_ui = session
                .surface(SurfaceId::ROOT)
                .ok_or("missing primary surface")?;
            assert!(
                find_node_by_key(&root_ui.tree, root_ui.root, "bento_overview_wall").is_some(),
                "default startup surface must be Overview Bento Wall"
            );
        }

        // Paint Overview in Light theme first so it holds settled light colors while parked.
        app.theme = GalleryTheme::Light;
        let run_frame = |session: &mut HostSession,
                         app: &mut GalleryApp,
                         text: &mut TextLayoutCache,
                         surface: SurfaceId,
                         now: Instant|
         -> Result<fret_core::WakeDemand> {
            let ui = session.surface_mut(surface).ok_or("missing surface")?;
            let (input, mut env) = headless_frame_input(ui.root, SCREEN, 1.0);
            env.color_scheme = Some(match app.theme.system_theme() {
                Theme::Dark => ColorScheme::Dark,
                Theme::Light => ColorScheme::Light,
            });
            env.high_contrast = app.theme == GalleryTheme::HighContrast;
            ui.store.set_surface_environment(&ui.tree, ui.root, env);
            ui.step_with_app_at(surface, input, now, text, app)?;
            Ok(ui.wake_demand(ui.tree.frame_monotonic_ns()).demand())
        };

        let t0 = Instant::now();
        run_frame(&mut session, &mut app, &mut text, CATALOG_SURFACE, t0)?;
        run_frame(
            &mut session,
            &mut app,
            &mut text,
            CATALOG_SURFACE,
            t0 + Duration::from_millis(200),
        )?;
        let light_bg = {
            let ui = session.surface(CATALOG_SURFACE).unwrap();
            let root = verification::required(ui, "showcase_root")?;
            ui.tree.style(root).unwrap().background
        };
        assert!(
            light_bg.r > 0.8 && light_bg.g > 0.8 && light_bg.b > 0.8,
            "Overview should settle to light background first, got {light_bg:?}"
        );

        // Switch to Studio, then flip theme to Dark while Studio is active.
        let _ = session.prepare_show(app.as_mut(), STUDIO_SURFACE)?;
        run_frame(
            &mut session,
            &mut app,
            &mut text,
            STUDIO_SURFACE,
            t0 + Duration::from_millis(250),
        )?;
        app.theme = GalleryTheme::Dark;
        run_frame(
            &mut session,
            &mut app,
            &mut text,
            STUDIO_SURFACE,
            t0 + Duration::from_millis(300),
        )?;

        // Now switch back to Overview via `prepare_show` and render Frame 0 (`Duration::ZERO`):
        // Frame 0 MUST already have the exact dark background AND zero active color transitions!
        let _ = session.prepare_show(app.as_mut(), CATALOG_SURFACE)?;
        run_frame(
            &mut session,
            &mut app,
            &mut text,
            CATALOG_SURFACE,
            t0 + Duration::from_millis(300),
        )?;
        let ui = session.surface(CATALOG_SURFACE).unwrap();
        let root = verification::required(ui, "showcase_root")?;
        let dark_bg = ui.tree.style(root).unwrap().background;
        assert!(
            dark_bg.r < 0.1 && dark_bg.g < 0.1 && dark_bg.b < 0.1,
            "Overview frame 0 after Dark switch in Studio must snap immediately to dark bg (no FOWT), got {dark_bg:?}"
        );
        assert!(
            !ui.tree.has_active_animations(),
            "Overview frame 0 after Dark switch must have zero active color transitions"
        );
        Ok(())
    }

    #[test]
    fn idle_settlement_ratchet_parks_with_zero_redraws_and_steady_hud() -> Result<()> {
        let (host, mut app, _) = build_app_host(false)?;
        let mut session = host.into_session()?;
        let mut text = showcase_fonts(true);
        let pause_story_id = *app
            .story_surfaces
            .get(&format!("{OPEN_STORY}game.pause-menu"))
            .ok_or("missing game.pause-menu story")?;

        let mut now = Instant::now();
        for surface in [CATALOG_SURFACE, APP_SURFACE, STUDIO_SURFACE, pause_story_id] {
            let _ = session.prepare_show(app.as_mut(), surface)?;
            // Initial mount + finite entrance motion settle + 1-shot telemetry publish.
            for _ in 0..8 {
                now += Duration::from_millis(60);
                let ui = session.surface_mut(surface).unwrap();
                let (mut input, mut env) = headless_frame_input(ui.root, SCREEN, 1.0);
                input.delta_seconds = 0.06;
                env.color_scheme = Some(ColorScheme::Dark);
                ui.store.set_surface_environment(&ui.tree, ui.root, env);
                let res = ui.step_with_app_at(surface, input, now, &mut text, app.as_mut())?;
                if res.repainted() {
                    let _ = app.finish_presented_telemetry(surface);
                }
            }

            // Now run 10 consecutive idle ticks simulating native `before_frame` + `step` + `presented`:
            // MUST remain `WakeDemand::Parked`, trigger ZERO store mutations / redraws, and display `"Parked"`.
            for tick in 0..10 {
                now += Duration::from_millis(16);
                let ui = session.surface_mut(surface).unwrap();
                let rev_before = ui.store.value_revision();
                let draw_rev_before = ui.draw_list().revision();
                app.sync_shared_state(surface, ui);
                assert_eq!(
                    ui.store.value_revision(),
                    rev_before,
                    "surface {surface:?} tick {tick}: idle sync_shared_state must not dirty store"
                );
                assert!(
                    !ui.store.has_pending_publication(&ui.tree),
                    "surface {surface:?} tick {tick}: idle store must have no pending publication"
                );
                assert!(
                    !ui.tree.has_anim_frame_request(),
                    "surface {surface:?} tick {tick}: idle tree must not self-request anim frame"
                );
                assert!(
                    !ui.tree.has_active_animations(),
                    "surface {surface:?} tick {tick}: idle tree must have zero active animations"
                );
                let mono_ns = ui.tree.frame_monotonic_ns();
                let demand = ui.wake_demand(mono_ns).demand();
                assert_eq!(
                    demand,
                    fret_core::WakeDemand::Parked,
                    "surface {surface:?} tick {tick}: idle surface must remain WakeDemand::Parked (mono_ns={mono_ns}, tree={:?}, controls={:?}, focused={:?})",
                    ui.tree.surface_wake_demand(ui.root, mono_ns),
                    ui.controls
                        .surface_timer_wake_demand(&ui.tree, ui.root, mono_ns),
                    ui.tree.focused(),
                );
                let wake_path = ui
                    .store
                    .find_path("showcase.perf.wake")
                    .ok_or("missing showcase.perf.wake")?;
                assert_eq!(
                    ui.store.get(wake_path).and_then(UiValue::as_str),
                    Some("Parked"),
                    "surface {surface:?} tick {tick}: HUD wake text must stay steadily Parked"
                );
                let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
                input.delta_seconds = 0.016;
                let res = ui.step_with_app_at(surface, input, now, &mut text, app.as_mut())?;
                assert!(
                    !res.repainted(),
                    "surface {surface:?} tick {tick}: idle step must not repaint"
                );
                assert_eq!(
                    ui.draw_list().revision(),
                    draw_rev_before,
                    "surface {surface:?} tick {tick}: idle draw_list revision must not churn"
                );
                let cmds = app.finish_presented_telemetry(surface);
                assert!(
                    cmds.is_empty(),
                    "surface {surface:?} tick {tick}: settled telemetry must emit zero HostCommands, got {cmds:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn shadcn_palette_presets_switch_without_remount_and_update_tokens() -> Result<()> {
        let (mut gallery, _) = HeadlessGallery::new()?;
        let catalog = StoryCatalog::discover()?;
        let (catalog_id, mut ui) =
            mount_catalog_index(&mut gallery.app, &catalog, compile_catalog_index(&catalog)?)?;
        step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
        let root_before = ui.root;

        let mut backgrounds = BTreeMap::new();
        for (label, expected_theme) in [
            ("Dark", GalleryTheme::Dark),
            ("Light", GalleryTheme::Light),
            ("Zinc", GalleryTheme::Zinc),
            ("Blue", GalleryTheme::Blue),
            ("Rose", GalleryTheme::Rose),
            ("Amber", GalleryTheme::Amber),
            ("Pine", GalleryTheme::Pine),
            ("Contrast", GalleryTheme::HighContrast),
        ] {
            let trigger = verification::by_label(&ui, "Customize")?;
            click_node(&mut gallery, catalog_id, &mut ui, trigger, SCREEN)?;
            step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
            let chip = verification::by_label(&ui, &format!("Palette: {label}"))
                .or_else(|_| verification::by_label(&ui, label))?;
            click_node(&mut gallery, catalog_id, &mut ui, chip, SCREEN)?;
            step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
            assert_eq!(gallery.app.theme, expected_theme);
            assert_eq!(ui.root, root_before, "palette switch must not remount");
            let root_box = verification::required(&ui, "showcase_root")?;
            backgrounds.insert(
                expected_theme.name(),
                ui.tree.style(root_box).unwrap().background,
            );
            dispatch_gallery_event(
                &mut gallery,
                catalog_id,
                &mut ui,
                gallery_key(KeyCode::Escape),
            );
            step_headless(&mut gallery, catalog_id, &mut ui, SCREEN)?;
        }
        // Distinct surface hues across Dark, Light, Zinc, Blue, Rose, Amber, Pine.
        assert_ne!(backgrounds["dark"], backgrounds["blue"]);
        assert_ne!(backgrounds["blue"], backgrounds["rose"]);
        assert_ne!(backgrounds["rose"], backgrounds["amber"]);
        assert_ne!(backgrounds["dark"], backgrounds["zinc"]);
        assert_ne!(backgrounds["light"], backgrounds["pine"]);
        Ok(())
    }

    #[test]
    fn mixed_interactive_and_telemetry_frame_preserves_business_snapshot_and_settles() -> Result<()>
    {
        let (host, mut app, _) = build_app_host(false)?;
        let mut session = host.into_session()?;
        let mut text = showcase_fonts(true);
        let mut now = Instant::now();
        let _ = session.prepare_show(app.as_mut(), CATALOG_SURFACE)?;

        // Warm until settled & parked (single-line status & primed frame_us so ShowcaseBar
        // height stays constant during the discrete mixed-frame check).
        app.status = "Interactive step 0".into();
        for _ in 0..10 {
            now += Duration::from_millis(60);
            app.frame_started.insert(CATALOG_SURFACE, Instant::now());
            let ui = session.surface_mut(CATALOG_SURFACE).unwrap();
            let (mut input, mut env) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.06;
            env.color_scheme = Some(ColorScheme::Dark);
            ui.store.set_surface_environment(&ui.tree, ui.root, env);
            let res = ui.step_with_app_at(CATALOG_SURFACE, input, now, &mut text, app.as_mut())?;
            if res.repainted() {
                let _ = app.finish_presented_telemetry(CATALOG_SURFACE);
            }
        }
        // Frame 1: discrete real business change (same-line status text update, no ongoing motion).
        now += Duration::from_millis(16);
        app.status = "Interactive step A".into();
        app.frame_started.insert(CATALOG_SURFACE, Instant::now());
        {
            let ui = session.surface_mut(CATALOG_SURFACE).unwrap();
            let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.016;
            let res = ui.step_with_app_at(CATALOG_SURFACE, input, now, &mut text, app.as_mut())?;
            assert!(res.repainted(), "business commit frame must repaint");
        }
        let cmds_after_1 = app.finish_presented_telemetry(CATALOG_SURFACE);
        assert_eq!(
            cmds_after_1.len(),
            1,
            "business frame must request exactly 1 bounded settle redraw"
        );
        assert!(
            app.last_frame_us.contains_key(&CATALOG_SURFACE),
            "business frame must record frame timing"
        );

        // Frame 2: MIXED frame — a second real interactive mutation lands on the same frame as
        // Frame 1's pending telemetry publish! MUST NOT be swallowed as telemetry-only.
        now += Duration::from_millis(16);
        app.status = "Interactive step B".into();
        app.frame_started.insert(CATALOG_SURFACE, Instant::now());
        {
            let ui = session.surface_mut(CATALOG_SURFACE).unwrap();
            let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.016;
            let res = ui.step_with_app_at(CATALOG_SURFACE, input, now, &mut text, app.as_mut())?;
            assert!(res.repainted(), "mixed frame must repaint");
        }
        assert!(
            !app.telemetry[&CATALOG_SURFACE].telemetry_only_frame,
            "mixed interactive+telemetry frame must NEVER be classified as telemetry_only_frame"
        );
        let cmds_after_2 = app.finish_presented_telemetry(CATALOG_SURFACE);
        assert_eq!(
            cmds_after_2.len(),
            1,
            "mixed frame must still emit one bounded settle redraw for its final metrics"
        );

        // Frame 3: pure bounded settle redraw publishes final snapshot and parks!
        now += Duration::from_millis(16);
        {
            let ui = session.surface_mut(CATALOG_SURFACE).unwrap();
            let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.016;
            let _ = ui.step_with_app_at(CATALOG_SURFACE, input, now, &mut text, app.as_mut())?;
        }
        let cmds_after_3 = app.finish_presented_telemetry(CATALOG_SURFACE);
        assert!(
            cmds_after_3.is_empty(),
            "pure settle frame must emit zero follow-up Redraw commands, got {cmds_after_3:?}"
        );

        // Frame 4: genuinely idle — zero repaints, steady Parked HUD.
        now += Duration::from_millis(16);
        let ui = session.surface_mut(CATALOG_SURFACE).unwrap();
        let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
        input.delta_seconds = 0.016;
        let res = ui.step_with_app_at(CATALOG_SURFACE, input, now, &mut text, app.as_mut())?;
        assert!(
            !res.repainted(),
            "settled surface must not repaint after settle frame"
        );
        let wake_path = ui.store.find_path("showcase.perf.wake").unwrap();
        assert_eq!(
            ui.store.get(wake_path).and_then(UiValue::as_str),
            Some("Parked")
        );
        let status_path = ui.store.find_path("showcase.status").unwrap();
        assert_eq!(
            ui.store.get(status_path).and_then(UiValue::as_str),
            Some("Interactive step B")
        );
        Ok(())
    }

    #[test]
    fn hud_wake_status_truthfully_reports_scheduled_deadlines_and_active_motion() -> Result<()> {
        let (host, mut app, _) = build_app_host(false)?;
        let mut session = host.into_session()?;
        let mut text = showcase_fonts(true);
        let mut now = Instant::now();
        let _ = session.prepare_show(app.as_mut(), APP_SURFACE)?;

        // 1. Settle APP_SURFACE to Parked.
        for _ in 0..8 {
            now += Duration::from_millis(60);
            let ui = session.surface_mut(APP_SURFACE).unwrap();
            let (mut input, mut env) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.06;
            env.color_scheme = Some(ColorScheme::Dark);
            ui.store.set_surface_environment(&ui.tree, ui.root, env);
            let res = ui.step_with_app_at(APP_SURFACE, input, now, &mut text, app.as_mut())?;
            if res.repainted() {
                let _ = app.finish_presented_telemetry(APP_SURFACE);
            }
        }
        {
            let ui = session.surface(APP_SURFACE).unwrap();
            let wake_path = ui.store.find_path("showcase.perf.wake").unwrap();
            assert_eq!(
                ui.store.get(wake_path).and_then(UiValue::as_str),
                Some("Parked")
            );
        }

        // 2. Push a real timed toast (OneShotDeadline without continuous animation once entered).
        {
            let ui = session.surface_mut(APP_SURFACE).unwrap();
            app.push_toast(
                APP_SURFACE,
                ui,
                "Scheduled reminder",
                Some(Duration::from_secs(5)),
            );
        }
        // Let the toast entrance finish (~350ms) while the 5s dismissal timer stays Scheduled!
        for _ in 0..10 {
            now += Duration::from_millis(50);
            let ui = session.surface_mut(APP_SURFACE).unwrap();
            let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.05;
            let res = ui.step_with_app_at(APP_SURFACE, input, now, &mut text, app.as_mut())?;
            if res.repainted() {
                let _ = app.finish_presented_telemetry(APP_SURFACE);
            }
        }
        {
            let ui = session.surface(APP_SURFACE).unwrap();
            let demand = ui.wake_demand(ui.tree.frame_monotonic_ns()).demand();
            assert!(
                matches!(demand, fret_core::WakeDemand::OneShotDeadline { .. }),
                "active toast timer must produce WakeDemand::OneShotDeadline, got {demand:?}"
            );
            let wake_path = ui.store.find_path("showcase.perf.wake").unwrap();
            assert_eq!(
                ui.store.get(wake_path).and_then(UiValue::as_str),
                Some("Scheduled"),
                "HUD must truthfully label OneShotDeadline as Scheduled, never Parked"
            );
        }
        // Verify zero feedback spin while waiting on OneShotDeadline.
        now += Duration::from_millis(16);
        {
            let ui = session.surface_mut(APP_SURFACE).unwrap();
            let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.016;
            let res = ui.step_with_app_at(APP_SURFACE, input, now, &mut text, app.as_mut())?;
            assert!(
                !res.repainted(),
                "Scheduled timer HUD must not trigger spurious repaints before deadline"
            );
        }

        // 3. Continuous motion (`StoryMotion` playing) reports "Active".
        app.motion
            .get_mut(&APP_SURFACE)
            .expect("APP_SURFACE StoryMotion")
            .apply_action("gallery.motion.play", "");
        now += Duration::from_millis(16);
        {
            let ui = session.surface_mut(APP_SURFACE).unwrap();
            let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.016;
            let _ = ui.step_with_app_at(APP_SURFACE, input, now, &mut text, app.as_mut())?;
            let wake_path = ui.store.find_path("showcase.perf.wake").unwrap();
            assert_eq!(
                ui.store.get(wake_path).and_then(UiValue::as_str),
                Some("Active"),
                "HUD must report continuous motion as Active"
            );
        }
        Ok(())
    }

    #[test]
    fn steady_state_gallery_frame_incurs_zero_heap_allocations() -> Result<()> {
        let (host, mut app, _) = build_app_host(false)?;
        let mut session = host.into_session()?;
        let mut text = showcase_fonts(true);
        let pause_story_id = *app
            .story_surfaces
            .get(&format!("{OPEN_STORY}game.pause-menu"))
            .ok_or("missing game.pause-menu story")?;

        let mut now = Instant::now();
        for surface in [CATALOG_SURFACE, APP_SURFACE, STUDIO_SURFACE, pause_story_id] {
            let _ = session.prepare_show(app.as_mut(), surface)?;
            for _ in 0..10 {
                now += Duration::from_millis(60);
                let ui = session.surface_mut(surface).unwrap();
                let (mut input, mut env) = headless_frame_input(ui.root, SCREEN, 1.0);
                input.delta_seconds = 0.06;
                env.color_scheme = Some(ColorScheme::Dark);
                ui.store.set_surface_environment(&ui.tree, ui.root, env);
                let res = ui.step_with_app_at(surface, input, now, &mut text, app.as_mut())?;
                if res.repainted() {
                    let _ = app.finish_presented_telemetry(surface);
                }
            }
            // Verify truthful allocation metric label.
            {
                let ui = session.surface(surface).unwrap();
                let alloc_path = ui
                    .store
                    .find_path("showcase.perf.alloc")
                    .ok_or("missing showcase.perf.alloc")?;
                assert_eq!(
                    ui.store.get(alloc_path).and_then(UiValue::as_str),
                    Some("0 B target"),
                    "HUD allocation metric must be labeled truthfully"
                );
            }
            // Warm one extra settled frame before measuring.
            now += Duration::from_millis(16);
            {
                let ui = session.surface_mut(surface).unwrap();
                let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
                input.delta_seconds = 0.016;
                let res = ui.step_with_app_at(surface, input, now, &mut text, app.as_mut())?;
                assert!(!res.repainted());
            }
            // Measure steady-state Gallery hooks & full frame allocations:
            // Gallery's own sync + telemetry hooks MUST incur 0 B on every surface, and the full
            // `step_with_app_at` frame MUST incur 0 B on Overview, App, and Story (with code view).
            now += Duration::from_millis(16);
            let ui = session.surface_mut(surface).unwrap();
            let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
            input.delta_seconds = 0.016;
            let shared_alloc = allocation_counter::measure(|| {
                app.sync_shared_state(surface, ui);
            });
            assert_eq!(
                shared_alloc.count_total, 0,
                "surface {surface:?}: steady-state sync_shared_state must incur 0 heap allocations, got {shared_alloc:?}"
            );
            let alloc = allocation_counter::measure(|| {
                let res = ui
                    .step_with_app_at(surface, input, now, &mut text, app.as_mut())
                    .expect("steady-state step");
                assert!(!res.repainted());
                let cmds = app.finish_presented_telemetry(surface);
                assert!(cmds.is_empty());
            });
            if surface != STUDIO_SURFACE {
                assert_eq!(
                    alloc.count_total, 0,
                    "surface {surface:?}: steady-state full Gallery frame must incur 0 heap allocations, got {alloc:?}"
                );
            } else {
                // Verify Gallery's own telemetry + code-view + shared-state hooks stay 0 B even
                // on Studio (where `BaseRuntime`'s multi-row TreeView mount batch runs in fret-base).
                let hook_alloc = allocation_counter::measure(|| {
                    app.prepare_surface(surface, ui);
                    let cmds = app.finish_presented_telemetry(surface);
                    assert!(cmds.is_empty());
                });
                assert_eq!(
                    hook_alloc.count_total, 0,
                    "STUDIO_SURFACE Gallery hooks must incur 0 heap allocations, got {hook_alloc:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn all_gallery_themes_and_syntax_scopes_meet_wcag_aa_contrast() -> Result<()> {
        fn linear_contrast(a: Color, b: Color) -> f32 {
            let luma = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b + 0.05;
            let la = luma(a);
            let lb = luma(b);
            la.max(lb) / la.min(lb)
        }

        let probe_src = r##"@fret(1)
import {
    AppTokens,
    dark as app_dark,
    high_contrast as app_high_contrast,
    light as app_light,
    pine_light as app_pine,
} from "@fret_ui/app"
import { gallery_amber, gallery_blue, gallery_rose, gallery_zinc } from "./themes.fret"

extern readonly probe_theme: String = "probe.theme"

export component Probe() {
    col @theme(apply:
        probe_theme == "light" ? app_light :
        probe_theme == "pine" ? app_pine :
        probe_theme == "high-contrast" ? app_high_contrast :
        probe_theme == "zinc" ? gallery_zinc :
        probe_theme == "blue" ? gallery_blue :
        probe_theme == "rose" ? gallery_rose :
        probe_theme == "amber" ? gallery_amber :
        app_dark
    ) {
        frame &base_pair(bg: $AppTokens.surface.base, color: $AppTokens.text.primary)
        frame &raised_pair(
            bg: $AppTokens.surface.raised,
            color: $AppTokens.text.secondary,
            border_color: $AppTokens.text.muted,
        )
        frame &selection_pair(
            bg: $AppTokens.text.selection,
            color: $AppTokens.text.primary,
            border_color: $AppTokens.surface.input,
        )
    }
}
"##;
        let blueprint = package::compile(
            "contrast_probe.fret",
            &[
                ("contrast_probe.fret", probe_src),
                ("themes.fret", GALLERY_THEMES),
            ],
            &[("app", "fret-ui-app")],
            &[],
        )?;
        let compiled = blueprint.compile(&[])?;
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let theme_path = store.path("probe.theme");
        let _ = store.set(theme_path, "dark".into());
        let mut mount = compiled.mount(&mut tree, &mut store, "Probe", MountOptions::default())?;
        let base_node = mount.named_node("base_pair").unwrap();
        let raised_node = mount.named_node("raised_pair").unwrap();
        let selection_node = mount.named_node("selection_pair").unwrap();

        for theme in [
            GalleryTheme::Dark,
            GalleryTheme::Light,
            GalleryTheme::Zinc,
            GalleryTheme::Blue,
            GalleryTheme::Rose,
            GalleryTheme::Amber,
            GalleryTheme::Pine,
            GalleryTheme::HighContrast,
        ] {
            let _ = store.set(theme_path, theme.name().into());
            mount.flush(&mut tree, &mut store)?;
            let base_style = tree.style(base_node).unwrap();
            let raised_style = tree.style(raised_node).unwrap();
            let sel_style = tree.style(selection_node).unwrap();

            let surface_base = base_style.background;
            let text_primary = base_style.text_color;
            let surface_raised = raised_style.background;
            let text_secondary = raised_style.text_color;
            let text_muted = raised_style.border_color;
            let text_selection = sel_style.background;

            for (pair, fg, bg) in [
                (
                    "text.primary on text.selection",
                    text_primary,
                    text_selection,
                ),
                ("text.primary on surface.base", text_primary, surface_base),
                (
                    "text.primary on surface.raised",
                    text_primary,
                    surface_raised,
                ),
                (
                    "text.secondary on surface.raised",
                    text_secondary,
                    surface_raised,
                ),
                ("text.muted on surface.raised", text_muted, surface_raised),
                (
                    "code_base_ink on surface.raised",
                    code_highlight::code_base_ink(theme),
                    surface_raised,
                ),
            ] {
                let ratio = linear_contrast(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "theme {:?}: {pair} contrast {ratio:.2}:1 < 4.5:1 (fg={fg:?}, bg={bg:?})",
                    theme.name()
                );
            }
            for (scope, color) in code_highlight::all_scope_colors(theme) {
                let ratio = linear_contrast(color, surface_raised);
                assert!(
                    ratio >= 4.5,
                    "theme {:?}: syntax scope `{scope}` on surface.raised contrast {ratio:.2}:1 < 4.5:1 (fg={color:?}, bg={surface_raised:?})",
                    theme.name()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn game_stories_resolve_and_upload_embedded_kenney_pngs() -> Result<()> {
        for (story_id, expected_min_sprites) in [
            ("game.encounter-hud", 6usize),
            ("game.overlays-and-dialogue", 4usize),
            ("game.combat-and-rpg", 5usize),
        ] {
            let (mut gallery, id, mut ui) = headless_story(story_id)?;
            let screen = UiSurface::Offscreen {
                width: 1280.0,
                height: 860.0,
                scale_factor: 1.0,
            };
            step_headless(&mut gallery, id, &mut ui, screen)?;
            let sprite_textures: Vec<fret_render::TextureId> = ui
                .draw_list()
                .commands()
                .iter()
                .filter_map(|cmd| match *cmd {
                    fret_render::DrawCmd::Sprite { texture, .. }
                    | fret_render::DrawCmd::ExternalTexture { texture, .. }
                        if texture.0 != 0 =>
                    {
                        Some(texture)
                    }
                    _ => None,
                })
                .collect();
            assert!(
                sprite_textures.len() >= expected_min_sprites,
                "{story_id}: expected at least {expected_min_sprites} resolved PNG sprite draws, got {}",
                sprite_textures.len()
            );
            #[cfg(feature = "backend-cpu")]
            {
                let mut cpu = fret_cpu::CpuUiRenderer::new();
                let mut rev = 0;
                assets::sync_new_cpu_textures(&mut cpu, &mut rev)?;
                assert!(rev > 0, "{story_id}: expected CPU texture catalog sync");
            }
        }
        Ok(())
    }
}
