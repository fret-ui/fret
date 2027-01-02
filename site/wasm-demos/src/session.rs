#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use std::{
    collections::BTreeMap,
    num::NonZeroU32,
    sync::{Arc, LazyLock},
};

pub(crate) use crate::frame::Size;
use fret_base::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};
use fret_core::{
    FrameClockSample, InputEvent, InputResponse, NodeId, OccupantId, ShortcutPlatform, UiTree,
    layout::{Direction, Length},
    paint::PaintCache,
    text::{ImePurpose, TextLayoutCache, Utf16Range},
};
use fret_data::{
    BlueprintDraft, BlueprintError, ColorScheme, DataStore, GpuAdmissionLimits, GpuSurfaceBounds,
    MountId, SandboxPolicy, SandboxTags, SurfaceEnvironment, TextureResolution, UiBlueprint,
    UiValue, ValueKey,
    asset::{AssetProvider, AssetStatus, AssetUri},
    frame::{SurfaceFrame, SurfaceFrameInput, SurfaceFrameResult},
    patch::{
        CustomTagSpec, EnvironmentScope, MountOptions, ReloadDecision, VirtualAdapterError,
        VirtualAdapters, VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualKeyOracle,
        VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
    },
    runtime::{BundleMaterialBinding, MountedBundle},
    schema::{
        AdapterDescriptor, AdapterTopology, TagDescriptor, UniformDescriptor, UniformSemantic,
        UniformType,
    },
};
use fret_render::{
    DrawList, MaterialId, TextureId,
    liquid_glass::{LIQUID_GLASS_HOST_PATH, LIQUID_GLASS_MATERIAL},
};
use fret_ui_assets::BuiltinAssetProvider;
use serde::Serialize;

use crate::source::{Diagnostic, PARSE_LIMITS, grant_assets};

/// Deterministic `MaterialId` reserved for declarative `@material("@fret/liquid-glass")`
/// in `WebPlayer`, matching the first material registered on `GpuPresenter`'s `WgpuUiRenderer`.
pub(crate) const LIQUID_GLASS_MATERIAL_ID: MaterialId = MaterialId(1);

const FIRST_EMBEDDED_TEXTURE_ID: u32 = 10_000;

#[derive(Clone)]
pub(crate) struct DecodedTexture {
    pub(crate) id: TextureId,
    pub(crate) size: [u32; 2],
    pub(crate) rgba: Arc<[u8]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LiquidGlassLayout {
    Parameterless,
    Compact,
    Full,
}

const COMPACT_LG_FIELDS: [&str; 5] = ["bezel_width", "dispersion", "frost", "ior", "tint"];
const FULL_LG_FIELDS: [&str; 13] = [
    "bezel_height",
    "bezel_width",
    "corner_exponent",
    "corner_radius",
    "dispersion",
    "flags",
    "frost",
    "ior",
    "light_angle_rad",
    "refract_strength",
    "specular",
    "tint",
    "vibrancy",
];

fn detect_liquid_glass_layout(blueprint: &UiBlueprint) -> Option<LiquidGlassLayout> {
    let shader = blueprint
        .material_shaders()
        .iter()
        .find(|shader| shader.name() == LIQUID_GLASS_MATERIAL)?;
    let params = shader.params();
    if params.is_empty() {
        return Some(LiquidGlassLayout::Parameterless);
    }
    if params.len() == COMPACT_LG_FIELDS.len()
        && params
            .iter()
            .zip(COMPACT_LG_FIELDS)
            .all(|(param, expected)| param.name == expected)
    {
        return Some(LiquidGlassLayout::Compact);
    }
    if params.len() == FULL_LG_FIELDS.len()
        && params
            .iter()
            .zip(FULL_LG_FIELDS)
            .all(|(param, expected)| param.name == expected)
    {
        return Some(LiquidGlassLayout::Full);
    }
    None
}

fn liquid_glass_uniforms(layout: LiquidGlassLayout) -> Vec<UniformDescriptor> {
    match layout {
        LiquidGlassLayout::Parameterless => Vec::new(),
        LiquidGlassLayout::Compact => vec![
            UniformDescriptor::new("bezel_width".into(), UniformType::Float, 0).with_required(true),
            UniformDescriptor::new("ior".into(), UniformType::Float, 4).with_required(true),
            UniformDescriptor::new("dispersion".into(), UniformType::Float, 8).with_required(true),
            UniformDescriptor::new("frost".into(), UniformType::Float, 12).with_required(true),
            UniformDescriptor::new("tint".into(), UniformType::Vec4, 16)
                .with_semantic(Some(UniformSemantic::LinearRgba))
                .with_required(true),
        ],
        LiquidGlassLayout::Full => vec![
            UniformDescriptor::new("corner_radius".into(), UniformType::Float, 0)
                .with_required(true),
            UniformDescriptor::new("corner_exponent".into(), UniformType::Float, 4)
                .with_required(true),
            UniformDescriptor::new("bezel_width".into(), UniformType::Float, 8).with_required(true),
            UniformDescriptor::new("bezel_height".into(), UniformType::Float, 12)
                .with_required(true),
            UniformDescriptor::new("ior".into(), UniformType::Float, 16).with_required(true),
            UniformDescriptor::new("refract_strength".into(), UniformType::Float, 20)
                .with_required(true),
            UniformDescriptor::new("dispersion".into(), UniformType::Float, 24).with_required(true),
            UniformDescriptor::new("frost".into(), UniformType::Float, 28).with_required(true),
            UniformDescriptor::new("tint".into(), UniformType::Vec4, 32)
                .with_semantic(Some(UniformSemantic::LinearRgba))
                .with_required(true),
            UniformDescriptor::new("vibrancy".into(), UniformType::Float, 48).with_required(true),
            UniformDescriptor::new("specular".into(), UniformType::Float, 52).with_required(true),
            UniformDescriptor::new("light_angle_rad".into(), UniformType::Float, 56)
                .with_required(true),
            UniformDescriptor::new("flags".into(), UniformType::U32, 60).with_required(true),
        ],
    }
}

fn decode_png_rgba8(bytes: &[u8]) -> Option<([u32; 2], Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16,
    );
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let pixels = &buf[..info.buffer_size()];
    let expected = (info.width as usize)
        .checked_mul(info.height as usize)?
        .checked_mul(4)?;
    let rgba = match info.color_type {
        png::ColorType::Rgba if pixels.len() == expected => pixels.to_vec(),
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(expected);
            for &[g, a] in pixels.as_chunks::<2>().0 {
                out.extend_from_slice(&[g, g, g, a]);
            }
            out
        }
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(expected);
            for &[r, g, b] in pixels.as_chunks::<3>().0 {
                out.extend_from_slice(&[r, g, b, 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(expected);
            for &g in pixels {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        _ => return None,
    };
    (rgba.len() == expected).then_some(([info.width, info.height], rgba))
}

const MAX_PHYSICAL_EDGE: u32 = 2048;
const MAX_SCALE: f32 = 2.0;
pub(crate) const MIN_TEXT_SCALE: f32 = 0.75;
pub(crate) const MAX_TEXT_SCALE: f32 = 2.5;
const NAMESPACE: &str = "mod.browser";
const SHIELD_PATH: &str = "demo.shield_max";
const PRIVATE_PATH: &str = "demo.private_gauge";
const TRACE_TOP_PATH: &str = "demo.trace_top";
const THEME_PATH: &str = "showcase.theme";
const DENSITY_PATH: &str = "showcase.density";
const TRACE_ADAPTER: &str = "trace_rows";
const ROW_COUNT: usize = 10_000;
const ROW_EXTENT_REM: f32 = 1.625;
const BASE_REM_PX: f32 = 16.0;
const TRACE_CAPACITY: usize = 32;
const TRACE_OVERSCAN: usize = 2;
const TRACE_VISIBLE: usize = 24;

fn row_height_for_scale(text_scale: f32) -> f32 {
    ROW_EXTENT_REM * BASE_REM_PX * text_scale
}

#[derive(Debug)]
struct TraceRowOracle {
    revision: VirtualRevision,
}

impl VirtualKeyOracle for TraceRowOracle {
    fn revision(&self) -> VirtualRevision {
        self.revision
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        if revision != self.revision {
            return Err(VirtualAdapterError::StaleRevision);
        }
        Ok((axis == VirtualAxis::Row && index < ROW_COUNT).then_some(ValueKey::U64(index as u64)))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        if revision != self.revision {
            return Err(VirtualAdapterError::StaleRevision);
        }
        match (axis, key) {
            (VirtualAxis::Row, ValueKey::U64(index)) if (*index as usize) < ROW_COUNT => {
                Ok(Some(*index as usize))
            }
            _ => Ok(None),
        }
    }
}

fn trace_rows_descriptor() -> TagDescriptor {
    let mut descriptor = CustomTagSpec::new("unused", &[])
        .try_descriptor("playground", 1, "playground.virtual")
        .unwrap();
    descriptor.key = "trace_viewport".into();
    descriptor.adapters.push(
        AdapterDescriptor::new(
            TRACE_ADAPTER.into(),
            "root".into(),
            AdapterTopology::Fixed,
            1,
            TRACE_CAPACITY as u32,
            "playground.reset".into(),
            "playground.lease".into(),
        )
        .with_row_type(Some("String".into())),
    );
    descriptor
}

static PLAYGROUND_TAGS: LazyLock<Vec<CustomTagSpec>> = LazyLock::new(|| {
    let mut tags = CONTROL_TAGS.to_vec();
    tags.push(
        CustomTagSpec::new("trace_viewport", &[])
            .with_sandbox_tag(SandboxTags::BOX)
            .with_authoring_descriptor(trace_rows_descriptor),
    );
    tags
});

fn cached_trace_label(cache: &mut [Option<UiValue>], index: usize) -> UiValue {
    if let Some(slot) = cache.get_mut(index) {
        if let Some(existing) = slot {
            return existing.clone();
        }
        let formatted = UiValue::from(format!("{:05}  ·  Signal recorded", index + 1));
        *slot = Some(formatted.clone());
        formatted
    } else {
        UiValue::from(format!("{:05}  ·  Signal recorded", index + 1))
    }
}

fn trace_window_snapshot(
    revision_num: u64,
    start: usize,
    row_height: f32,
    label_cache: &mut [Option<UiValue>],
) -> (VirtualWindowSnapshot, usize) {
    let start = start.min(ROW_COUNT.saturating_sub(TRACE_VISIBLE));
    let end = (start + TRACE_VISIBLE).min(ROW_COUNT);
    let band_start = start.saturating_sub(TRACE_OVERSCAN);
    let band_end = (end + TRACE_OVERSCAN).min(ROW_COUNT);
    let revision = VirtualRevision::new(1, revision_num);
    let oracle: Arc<dyn VirtualKeyOracle> = Arc::new(TraceRowOracle { revision });
    let rows = VirtualAxisWindow::new(ROW_COUNT, start..end, VirtualAxisSize::Fixed(row_height));
    let items = (band_start..band_end)
        .map(|index| VirtualWindowItem::new(index, cached_trace_label(label_cache, index)));
    let snapshot =
        VirtualWindowSnapshot::new(revision, oracle, rows, None, items).expect("valid window");
    (snapshot, band_start)
}

fn initial_virtual_adapters(
    row_height: f32,
    label_cache: &mut [Option<UiValue>],
) -> VirtualAdapters {
    let mut adapters = VirtualAdapters::default();
    let (snapshot, _) = trace_window_snapshot(1, 0, row_height, label_cache);
    adapters
        .insert(TRACE_ADAPTER, snapshot)
        .expect("trace adapter");
    adapters
}

impl Size {
    pub(crate) fn new(width: f32, height: f32, dpr: f32) -> Self {
        Self::with_max_edge(width, height, dpr.min(MAX_SCALE), MAX_PHYSICAL_EDGE)
    }
}

pub(crate) struct Session {
    pub(crate) tree: UiTree,
    store: DataStore,
    base: BaseRuntime,
    mount: Option<MountedBundle>,
    input_roles: Vec<(String, fret_core::SeatId)>,
    pub(crate) policy: SandboxPolicy,
    trusted: bool,
    liquid_glass_layout: Option<LiquidGlassLayout>,
    decoded_textures: BTreeMap<String, DecodedTexture>,
    next_texture_id: u32,
    pub(crate) size: Size,
    theme: ColorScheme,
    theme_name: &'static str,
    density: &'static str,
    contrast: bool,
    text_scale: f32,
    pub(crate) text: TextLayoutCache,
    pub(crate) paint: PaintCache,
    pub(crate) list: DrawList,
    pub(crate) painted: u64,
    force_extract: bool,
    clock: FrameClockSample,
    trace_start: usize,
    trace_row_height: f32,
    trace_revision: u64,
    trace_labels: Vec<Option<UiValue>>,
    #[cfg(test)]
    host_action_count: u64,
}

impl Session {
    pub(crate) fn new(text: TextLayoutCache, mac_keys: bool, trusted: bool) -> Self {
        let mut tree = UiTree::new();
        tree.set_shortcut_platform(if mac_keys {
            ShortcutPlatform::MacOs
        } else {
            ShortcutPlatform::Control
        });
        let store = DataStore::new();
        let mut paint = PaintCache::new();
        paint.enable_damage_tracking();
        let policy = if trusted {
            SandboxPolicy::trusted().with_parse_limits(PARSE_LIMITS)
        } else {
            let mut policy =
                SandboxPolicy::for_mount(MountId(NAMESPACE.into())).with_parse_limits(PARSE_LIMITS);
            policy.allowed_tags = policy.allowed_tags | SandboxTags::VIEWPORT | SandboxTags::CUSTOM;
            policy.gpu_surface = Some(
                GpuSurfaceBounds::new([MAX_PHYSICAL_EDGE; 2], MAX_SCALE, NonZeroU32::MIN)
                    .expect("valid GPU surface bounds"),
            );
            policy.limits.gpu = GpuAdmissionLimits::default().with(|options| {
                options.max_backdrop_blurs = 4;
                options.max_nesting_depth = 8;
            });
            policy
                .allow_read(SHIELD_PATH)
                .allow_read(PRIVATE_PATH)
                .allow_read(TRACE_ADAPTER)
                .allow_read(TRACE_TOP_PATH)
                .allow_read(THEME_PATH)
                .allow_read(DENSITY_PATH)
                .allow_read(LIQUID_GLASS_HOST_PATH);
            grant_assets(&mut policy);
            policy
        };
        let mut session = Self {
            tree,
            store,
            base: BaseRuntime::default(),
            mount: None,
            input_roles: Vec::new(),
            policy,
            trusted,
            liquid_glass_layout: None,
            decoded_textures: BTreeMap::new(),
            next_texture_id: FIRST_EMBEDDED_TEXTURE_ID,
            size: Size::new(640.0, 480.0, 1.0),
            theme: ColorScheme::Dark,
            theme_name: "dark",
            density: "regular",
            contrast: false,
            text_scale: 1.0,
            text,
            paint,
            list: DrawList::new(),
            painted: 0,
            force_extract: true,
            clock: FrameClockSample {
                frame_epoch: 0,
                dt_seconds: 0.0,
                monotonic_ns: 0,
            },
            trace_start: 0,
            trace_row_height: row_height_for_scale(1.0),
            trace_revision: 1,
            trace_labels: vec![None; ROW_COUNT],
            #[cfg(test)]
            host_action_count: 0,
        };
        session.set_shield_max(100);
        let private_gauge = session.store.path(PRIVATE_PATH);
        let _ = session.store.set(private_gauge, UiValue::I64(48));
        let trace_top = session.store.path(TRACE_TOP_PATH);
        let _ = session
            .store
            .set(trace_top, UiValue::Length(Length::Px(0.0)));
        let theme_path = session.store.path(THEME_PATH);
        let _ = session
            .store
            .set(theme_path, UiValue::from(session.theme_name));
        let density_path = session.store.path(DENSITY_PATH);
        let _ = session
            .store
            .set(density_path, UiValue::from(session.density));
        session
    }

    fn environment(&self) -> SurfaceEnvironment {
        let mut env =
            SurfaceEnvironment::new(self.size.viewport(), self.size.scale, self.size.scale)
                .with_font_scale(self.text_scale);
        env.color_scheme = Some(self.theme);
        env.high_contrast = self.contrast;
        env
    }

    pub(crate) fn register_font_bytes(&mut self, bytes: &[u8]) -> usize {
        let count = self.text.register_font_bytes(bytes);
        if count > 0 {
            self.force_extract = true;
            if let Some(root) = self.root() {
                self.tree.mark_dirty(
                    root,
                    fret_core::DirtyFlags::LAYOUT | fret_core::DirtyFlags::PAINT,
                );
            }
        }
        count
    }

    pub(crate) fn set_text_scale(&mut self, scale: f32) -> Result<f32, String> {
        if !scale.is_finite() || !(MIN_TEXT_SCALE..=MAX_TEXT_SCALE).contains(&scale) {
            return Err(format!(
                "Text scale must be finite and within {MIN_TEXT_SCALE}..={MAX_TEXT_SCALE} (got {scale})"
            ));
        }
        if (self.text_scale - scale).abs() > f32::EPSILON {
            self.text_scale = scale;
            self.force_extract = true;
            if let Some(mount) = &self.mount {
                self.store.set_surface_environment(
                    &self.tree,
                    mount.presenting_surface(),
                    self.environment(),
                );
            }
            self.seed_virtual_rows();
        }
        Ok(self.text_scale)
    }

    pub(crate) fn set_density(&mut self, density: &str) -> Result<&'static str, String> {
        let normalized = match density {
            "compact" => "compact",
            "regular" | "standard" => "regular",
            "comfortable" => "comfortable",
            "touch" => "touch",
            other => {
                return Err(format!(
                    "Unknown density `{other}` (expected compact, regular, comfortable, or touch)"
                ));
            }
        };
        if self.density != normalized {
            self.density = normalized;
            self.force_extract = true;
            let density_path = self.store.path(DENSITY_PATH);
            let _ = self.store.set(density_path, UiValue::from(self.density));
        }
        Ok(self.density)
    }

    pub(crate) fn live_node_count(&self) -> u32 {
        self.mount
            .as_ref()
            .map_or(0, |mount| mount.live_nodes().count() as u32)
    }

    pub(crate) fn resize(&mut self, size: Size) {
        if self.size != size {
            self.size = size;
            self.force_extract = true;
        }
    }

    pub(crate) fn preferences(&mut self, theme: &str, rtl: bool) {
        let (scheme, contrast, canonical) = match theme {
            "light" => (ColorScheme::Light, false, "light"),
            "pine" => (ColorScheme::Light, false, "pine"),
            "hc" | "high-contrast" => (ColorScheme::Dark, true, "high-contrast"),
            _ => (ColorScheme::Dark, false, "dark"),
        };
        self.theme = scheme;
        self.contrast = contrast;
        self.theme_name = canonical;
        self.force_extract = true;
        let theme_path = self.store.path(THEME_PATH);
        let _ = self.store.set(theme_path, UiValue::from(self.theme_name));
        let (locale, direction) = if rtl {
            ("he", Direction::Rtl)
        } else {
            ("en", Direction::Ltr)
        };
        self.store.set_system_locale(Some(locale), direction);
        if let Some(mount) = &self.mount {
            self.store.set_surface_environment(
                &self.tree,
                mount.presenting_surface(),
                self.environment(),
            );
        }
    }

    pub(crate) fn root(&self) -> Option<NodeId> {
        self.mount.as_ref().map(|mount| mount.root())
    }

    pub(crate) fn set_input_roles(
        &mut self,
        roles: crate::input_roles::InputRoles,
    ) -> Result<(), &'static str> {
        if self.mount.is_some() {
            return Err("Configure input roles before loading the first bundle");
        }
        self.input_roles = roles.0;
        Ok(())
    }

    pub(crate) fn decoded_textures(&self) -> impl Iterator<Item = &DecodedTexture> {
        self.decoded_textures.values()
    }

    pub(crate) fn uses_liquid_glass(&self) -> bool {
        self.liquid_glass_layout.is_some()
    }

    fn resolve_embedded_png_textures(&mut self) {
        let Some(mount) = self.mount.as_mut() else {
            return;
        };
        let bundle = mount.bundle();
        let mut image_uris = Vec::new();
        for id in 0..bundle.asset_count() {
            let Some(asset) = bundle.asset(id).filter(|asset| asset.kind() == 2) else {
                continue;
            };
            let Some(path) = bundle.string(asset.path_id()) else {
                continue;
            };
            if path.to_ascii_lowercase().ends_with(".png") {
                image_uris.push(path.to_owned());
            }
        }
        if image_uris.is_empty() {
            return;
        }
        let mut builtins = BuiltinAssetProvider::new();
        let mut resolved_any = false;
        for uri_str in image_uris {
            let tex_id = if let Some(cached) = self.decoded_textures.get(&uri_str) {
                Some(cached.id)
            } else if let AssetStatus::Ready { bytes, .. } = builtins.fetch(&uri_str) {
                decode_png_rgba8(bytes.as_ref()).map(|(size, rgba)| {
                    let id = TextureId(self.next_texture_id);
                    self.next_texture_id += 1;
                    self.decoded_textures.insert(
                        uri_str.clone(),
                        DecodedTexture {
                            id,
                            size,
                            rgba: Arc::from(rgba),
                        },
                    );
                    id
                })
            } else {
                None
            };
            if let Some(tex_id) = tex_id
                && let Ok(asset_uri) = AssetUri::new(&uri_str)
            {
                let _ = self
                    .store
                    .set_texture_resolution(&asset_uri, TextureResolution::Ready(tex_id));
                resolved_any = true;
            }
        }
        if resolved_any {
            let _ = mount.flush(&mut self.tree, &mut self.store);
        }
    }

    pub(crate) fn reset_mount(&mut self) {
        if let Some(mut old_mount) = self.mount.take() {
            old_mount.unmount(&mut self.tree, &mut self.store);
        }
        self.base = BaseRuntime::default();
        self.liquid_glass_layout = None;
        self.force_extract = true;
    }

    pub(crate) fn reload(
        &mut self,
        blueprint: UiBlueprint,
    ) -> Result<Option<Survivors>, Diagnostic> {
        let focus = self.focus_snapshot();
        let scroll: Vec<_> = self
            .mount
            .iter()
            .flat_map(|mount| mount.live_nodes())
            .filter_map(|node| {
                let offset = self.tree.scroll_offset(node);
                (offset != [0.0, 0.0]).then_some((node, offset))
            })
            .collect();
        let requested_lg_layout = detect_liquid_glass_layout(&blueprint);
        if self.mount.is_some() && requested_lg_layout != self.liquid_glass_layout {
            if let Some(mut old_mount) = self.mount.take() {
                old_mount.unmount(&mut self.tree, &mut self.store);
            }
            self.base = BaseRuntime::default();
            self.liquid_glass_layout = None;
        }
        if let Some(mount) = self.mount.as_mut() {
            self.base
                .reload(&mut self.tree, &mut self.store, mount, blueprint)?;
        } else {
            let row_height = row_height_for_scale(self.text_scale);
            self.trace_row_height = row_height;
            let virtual_adapters = initial_virtual_adapters(row_height, &mut self.trace_labels);
            let options = MountOptions::default().with(|options| {
                options.namespace = Some(MountId(NAMESPACE.into()));
                options.track_changes = true;
                options.input_roles = self
                    .input_roles
                    .iter()
                    .map(|(name, seat)| (name.as_str().into(), *seat))
                    .collect();
                options.environment = EnvironmentScope::Initial(self.environment());
                options.virtual_adapters = Some(virtual_adapters);
            });
            let mut mount = if let Some(layout) = requested_lg_layout {
                let path = self.store.path(LIQUID_GLASS_HOST_PATH);
                let _ = self.store.set(path, 0.into());
                let uniforms = liquid_glass_uniforms(layout);
                let binding = BundleMaterialBinding::new(LIQUID_GLASS_MATERIAL, path, &uniforms)
                    .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?;
                let generation = self
                    .store
                    .material_registry_mut()
                    .register(LIQUID_GLASS_MATERIAL_ID, binding.layout().clone())
                    .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?;
                let _ = self
                    .store
                    .set_registered_material(path, LIQUID_GLASS_MATERIAL_ID, generation)
                    .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?;
                let module = blueprint.compile(&PLAYGROUND_TAGS)?;
                let mut mount = module.mount_with_admission(
                    &mut self.tree,
                    &mut self.store,
                    "Demo",
                    options.with_materials(vec![binding]),
                )?;
                if !self.trusted
                    && let Some(draft) = BlueprintDraft::from_mounted(&mount)
                    && let Err(issues) =
                        draft.apply(&mut self.tree, &mut self.store, &mut mount, &self.policy)
                {
                    mount.unmount(&mut self.tree, &mut self.store);
                    return Err(Diagnostic::from(
                        issues.into_iter().next().expect("sandbox error"),
                    ));
                }
                mount
            } else {
                BlueprintDraft::new(blueprint)
                    .mount_with_tags(
                        &mut self.tree,
                        &mut self.store,
                        "Demo",
                        options,
                        &self.policy,
                        &PLAYGROUND_TAGS,
                    )
                    .map_err(|issues| {
                        Diagnostic::from(issues.into_iter().next().expect("mount error"))
                    })?
            };
            if let Err(error) = self.base.attach(&mut self.tree, &mut self.store, &mount) {
                mount.unmount(&mut self.tree, &mut self.store);
                return Err(error.into());
            }
            let _ = mount.take_delta(&mut self.store);
            self.mount = Some(mount);
            self.liquid_glass_layout = requested_lg_layout;
        }
        self.resolve_embedded_png_textures();
        self.force_extract = true;
        self.seed_virtual_rows();
        let report = self.mount.as_ref().and_then(|mount| mount.reload_impact());
        Ok(report.map(|impact| {
            let mut result = Survivors {
                preserved: 0,
                reset: 0,
                removed: 0,
                entering: impact.entering.len(),
                focus_preserved: None,
                draft_preserved: None,
                ime_preserved: None,
                scroll_preserved: scroll
                    .iter()
                    .filter(|(node, offset)| self.tree.scroll_offset(*node) == *offset)
                    .count(),
                scroll_total: scroll.len(),
                nodes: Vec::new(),
            };
            let focus_now = self.focus_snapshot();
            if let Some(was) = focus {
                let same = focus_now
                    .as_ref()
                    .is_some_and(|now| now.occupant == was.occupant);
                result.focus_preserved = Some(same);
                if let Some(draft) = was.draft {
                    result.draft_preserved = Some(
                        same && focus_now.as_ref().and_then(|now| now.draft.as_ref())
                            == Some(&draft),
                    );
                }
                if was.marked.is_some() {
                    result.ime_preserved = Some(
                        same && focus_now.is_some_and(|now| {
                            now.marked == was.marked && now.ime_epoch == was.ime_epoch
                        }),
                    );
                }
            }
            for node in &impact.survivors {
                let reset = matches!(node.decision(), ReloadDecision::Reset(_))
                    || matches!(node.resources().event_route(), ReloadDecision::Reset(_));
                match node.decision() {
                    ReloadDecision::Remove => result.removed += 1,
                    _ if reset => result.reset += 1,
                    _ => result.preserved += 1,
                }
                if let Some(name) = node.evidence().key().or(node.evidence().handle()) {
                    result.nodes.push(SurvivorRow {
                        name: name.to_string(),
                        outcome: match node.decision() {
                            ReloadDecision::Remove => "Removed",
                            _ if reset => "Reset",
                            _ => "Preserved",
                        },
                    });
                }
            }
            result
        }))
    }

    fn seed_virtual_rows(&mut self) {
        let Some(root) = self.root() else {
            return;
        };
        let Some(viewport) = self.tree.find_by_key(root, "trace-viewport") else {
            return;
        };
        let row_height = row_height_for_scale(self.text_scale);
        let scroll_y = self.tree.scroll_offset(viewport)[1].max(0.0);
        let start =
            ((scroll_y / row_height).floor() as usize).min(ROW_COUNT.saturating_sub(TRACE_VISIBLE));
        if start == self.trace_start && (row_height - self.trace_row_height).abs() <= f32::EPSILON {
            return;
        }
        self.trace_start = start;
        self.trace_row_height = row_height;
        self.trace_revision += 1;
        let (snapshot, band_start) = trace_window_snapshot(
            self.trace_revision,
            start,
            row_height,
            &mut self.trace_labels,
        );
        if let Some(mount) = self.mount.as_mut() {
            let _ = mount.stage_virtual_adapter(TRACE_ADAPTER, snapshot);
        }
        let trace_top = self.store.path(TRACE_TOP_PATH);
        let _ = self.store.set(
            trace_top,
            UiValue::Length(Length::Px(band_start as f32 * row_height)),
        );
    }

    pub(crate) fn tick(&mut self, timestamp_ms: f64) -> Result<SurfaceFrameResult, BlueprintError> {
        self.seed_virtual_rows();
        let Some(mount) = self.mount.as_mut() else {
            return Ok(SurfaceFrameResult::new(
                false,
                fret_core::WakeDemand::Parked,
            ));
        };
        let ns = (timestamp_ms * 1_000_000.0) as u64;
        let previous = self.clock.monotonic_ns;
        self.clock = FrameClockSample {
            frame_epoch: self.clock.frame_epoch + 1,
            dt_seconds: ns.saturating_sub(previous).min(50_000_000) as f32 / 1_000_000_000.0,
            monotonic_ns: ns.max(previous),
        };
        let mut input =
            SurfaceFrameInput::new(mount.root(), self.size.viewport(), self.size.scale, 0.0)
                .with_clock(self.clock);
        input.force_extract = self.force_extract;
        let mut runtime = UiSurfaceRuntime::new(
            SurfaceFrame::new(
                &mut self.tree,
                &mut self.store,
                &mut self.text,
                &mut self.paint,
                &mut self.list,
            ),
            &mut self.base,
        );
        runtime
            .frame
            .tree_mut()
            .admit_anim_frame_requests(input.root);
        runtime.set_frame_metrics(input);
        // Local typed writes settle during publication. The demo does not execute host actions.
        #[cfg(test)]
        let mut dispatched_actions = 0u64;
        let _ = runtime.publish([mount], |_, _, _, _| {
            #[cfg(test)]
            {
                dispatched_actions += 1;
            }
        })?;
        #[cfg(test)]
        {
            self.host_action_count += dispatched_actions;
        }
        let frame = runtime.finish(input, |input, tree, text| {
            input.layout(tree, text);
            None
        })?;
        self.force_extract = false;
        self.painted += u64::from(frame.repainted());
        self.tree.drain_cues().for_each(drop);
        Ok(frame)
    }

    pub(crate) fn input(&mut self, input: InputEvent) -> InputResponse {
        self.root().map_or_else(InputResponse::default, |root| {
            self.base.dispatch(
                &mut self.tree,
                &mut self.store,
                root,
                input,
                Default::default(),
            )
        })
    }

    pub(crate) fn focus_callsign(&mut self) -> bool {
        let Some(root) = self.root() else {
            return false;
        };
        let Some(node) = self.tree.find_by_key(root, "callsign") else {
            return false;
        };
        self.tree.focused() == Some(node) || self.tree.set_focus_in(root, node)
    }

    pub(crate) fn editor_info(&mut self) -> Option<Editor> {
        let query = self.tree.ime_query(self.root()?, &mut self.text)?;
        let edit = self.tree.text_edit(query.node())?;
        let purpose = match query.purpose() {
            ImePurpose::Number => "numeric",
            ImePurpose::Decimal => "decimal",
            ImePurpose::Email => "email",
            ImePurpose::Url => "url",
            ImePurpose::Phone => "tel",
            ImePurpose::Search => "search",
            _ => "text",
        };
        Some(Editor {
            token: format!(
                "{}:{}:{}",
                query.node().semantics_id(),
                edit.editor_incarnation(),
                self.tree.text_ime_epoch(query.node())?
            ),
            rect: [
                query.cursor_area().x,
                query.cursor_area().y,
                query.cursor_area().height,
            ],
            purpose,
            marked: query.marked_range_utf16().is_some(),
        })
    }

    pub(crate) fn cancel_ime(&mut self) {
        if let (Some(root), Some(node)) = (self.root(), self.tree.focused()) {
            self.tree.discard_text_preedit(root, node);
        }
    }

    fn focus_snapshot(&self) -> Option<FocusSnapshot> {
        let node = self.tree.focused()?;
        Some(FocusSnapshot {
            occupant: self.tree.occupant_id(node)?,
            draft: self
                .tree
                .text_edit(node)
                .filter(|edit| edit.is_editing())
                .map(|edit| edit.draft().to_owned()),
            marked: self.tree.marked_range_utf16(node),
            ime_epoch: self.tree.text_ime_epoch(node),
        })
    }

    pub(crate) fn set_shield_max(&mut self, max: i64) {
        let path = self.store.path(SHIELD_PATH);
        let _ = self.store.set(path, UiValue::I64(max));
    }

    pub(crate) fn zero_divisor_faults(&self) -> u64 {
        self.store.evaluation_faults().zero_divisor
    }

    #[cfg(test)]
    pub(crate) fn store(&self) -> &DataStore {
        &self.store
    }

    #[cfg(test)]
    pub(crate) fn host_action_count(&self) -> u64 {
        self.host_action_count
    }

    #[cfg(test)]
    pub(crate) fn clear_force_extract(&mut self) {
        self.force_extract = false;
    }

    #[cfg(test)]
    pub(crate) fn force_repaint(&mut self) {
        self.force_extract = true;
    }
}

struct FocusSnapshot {
    occupant: OccupantId,
    draft: Option<String>,
    marked: Option<Utf16Range>,
    ime_epoch: Option<u64>,
}

#[derive(Serialize)]
pub(crate) struct Survivors {
    preserved: usize,
    reset: usize,
    removed: usize,
    entering: usize,
    focus_preserved: Option<bool>,
    draft_preserved: Option<bool>,
    ime_preserved: Option<bool>,
    scroll_preserved: usize,
    scroll_total: usize,
    nodes: Vec<SurvivorRow>,
}

#[derive(Serialize)]
struct SurvivorRow {
    name: String,
    outcome: &'static str,
}

#[derive(Serialize)]
pub(crate) struct Editor {
    token: String,
    rect: [f32; 3],
    purpose: &'static str,
    marked: bool,
}

#[cfg(test)]
#[test]
fn playground_presets_mount_and_paint_untrusted() {
    let ui: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
    );
    let mono: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    );
    macro_rules! preset {
        ($name:literal) => {
            (
                $name,
                include_str!(concat!("../../demos/playground/presets/", $name, ".fret")),
            )
        };
    }
    for (name, source) in [
        preset!("backdrop-blur"),
        preset!("dual-skin"),
        preset!("focus-draft"),
        preset!("game-hud"),
        preset!("nova-themes"),
        preset!("virtual-list"),
    ] {
        let mut text = TextLayoutCache::new();
        for font in [&ui, &mono] {
            assert_ne!(text.register_font_bytes(font), 0, "{name}");
        }
        let mut session = Session::new(text, false, false);
        let blueprint = crate::source::read(source, &session.policy, &ui, &mono)
            .unwrap_or_else(|issues| panic!("{name} produced {} source diagnostics", issues.len()));
        session
            .reload(blueprint)
            .unwrap_or_else(|_| panic!("{name} produced a mount diagnostic"));
        assert!(session.root().is_some(), "{name}");
        let frame = session.tick(16.0).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            frame.repainted() && !session.list.commands().is_empty(),
            "{name}"
        );
        assert!(session.list.is_balanced(), "{name}");
    }
}

#[cfg(test)]
#[test]
fn embedded_png_icon_resolves_and_emits_sprite_command() {
    use fret_render::DrawCmd;

    let ui: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
    );
    let mono: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    );
    let mut text = TextLayoutCache::new();
    assert_ne!(text.register_font_bytes(&ui), 0);
    assert_ne!(text.register_font_bytes(&mono), 0);

    let source = r#"@fret(1)
import "@fret_ui/game" as game

const sword_slots: List<game::SkillSlotItem> = [
    {
        id: 1u64,
        label: "Iron Blade",
        binding: "1",
        icon: "@fret_ui/stories/assets/kenney/iron_sword.png",
    },
]

export component Demo() {
    frame(w: .fill, h: .fill, align_x: .center, align_y: .center, pad: 16dp) {
        game::SkillBar(slots: sword_slots, current: 1u64)
    }
}
"#;
    let mut session = Session::new(text, false, true);
    let blueprint = crate::source::read(source, &session.policy, &ui, &mono)
        .unwrap_or_else(|issues| panic!("SkillBar PNG snippet diagnostics: {issues:?}"));
    session
        .reload(blueprint)
        .unwrap_or_else(|_| panic!("SkillBar PNG snippet failed to mount"));

    let decoded: Vec<_> = session.decoded_textures().collect();
    assert_eq!(
        decoded.len(),
        1,
        "expected iron_sword.png to be decoded once"
    );
    let sword_id = decoded[0].id;
    assert_eq!(sword_id, TextureId(FIRST_EMBEDDED_TEXTURE_ID));
    assert!(decoded[0].size[0] > 0 && decoded[0].size[1] > 0);
    assert_eq!(
        decoded[0].rgba.len(),
        (decoded[0].size[0] * decoded[0].size[1] * 4) as usize
    );

    let frame = session.tick(16.0).expect("tick SkillBar PNG snippet");
    assert!(frame.repainted());
    let has_sprite = session.list.commands().iter().any(|cmd| match cmd {
        DrawCmd::Sprite { texture, .. } => *texture == sword_id,
        _ => false,
    });
    assert!(
        has_sprite,
        "resolved iron_sword.png must emit a DrawCmd::Sprite with TextureId({sword_id:?})",
    );

    // Reloading the same snippet must reuse the cached decoded texture ID without re-decoding.
    let blueprint2 = crate::source::read(source, &session.policy, &ui, &mono)
        .unwrap_or_else(|issues| panic!("second compile produced {} diagnostics", issues.len()));
    session
        .reload(blueprint2)
        .unwrap_or_else(|_| panic!("second reload failed"));
    assert_eq!(session.decoded_textures().count(), 1);
    assert_eq!(
        session.decoded_textures().next().unwrap().id,
        TextureId(FIRST_EMBEDDED_TEXTURE_ID)
    );
}

#[cfg(test)]
#[test]
fn declarative_liquid_glass_material_emits_custom_material_command() {
    use fret_render::DrawCmd;

    let ui: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
    );
    let mono: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    );
    let mut text = TextLayoutCache::new();
    assert_ne!(text.register_font_bytes(&ui), 0);
    assert_ne!(text.register_font_bytes(&mono), 0);

    let source = r#"@fret(1)
export component Demo() {
    frame(w: 240dp, h: 100dp) @material("@fret/liquid-glass")
}
"#;
    let mut session = Session::new(text, false, false);
    let blueprint =
        crate::source::read(source, &session.policy, &ui, &mono).unwrap_or_else(|issues| {
            panic!("Liquid Glass snippet produced {} diagnostics", issues.len())
        });
    session
        .reload(blueprint)
        .unwrap_or_else(|_| panic!("Liquid Glass snippet failed to mount"));
    let frame = session.tick(16.0).expect("tick Liquid Glass snippet");
    assert!(frame.repainted());
    let emitted = session.list.commands().iter().any(|cmd| match cmd {
        DrawCmd::CustomMaterial { material, .. } => *material == LIQUID_GLASS_MATERIAL_ID,
        _ => false,
    });
    assert!(
        emitted,
        "declarative @material(\"@fret/liquid-glass\") must emit DrawCmd::CustomMaterial"
    );
}

#[cfg(test)]
#[test]
fn component_library_previews_mount_and_paint() {
    let ui: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
    );
    let mono: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    );
    let previews_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../components/previews");
    let mut entries: Vec<_> = std::fs::read_dir(&previews_dir)
        .expect("read site/components/previews")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("fret"))
        .collect();
    entries.sort();
    assert!(
        entries.len() >= 27,
        "expected at least 27 component library previews, found {}",
        entries.len()
    );
    for path in entries {
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let mut text = TextLayoutCache::new();
        for font in [&ui, &mono] {
            assert_ne!(text.register_font_bytes(font), 0, "{name}");
        }
        let mut session = Session::new(text, false, true);
        let blueprint =
            crate::source::read(&source, &session.policy, &ui, &mono).unwrap_or_else(|issues| {
                panic!(
                    "{name} produced {} source diagnostics: {issues:?}",
                    issues.len()
                )
            });
        session
            .reload(blueprint)
            .unwrap_or_else(|err| panic!("{name} produced a mount diagnostic: {err:?}"));
        assert!(session.root().is_some(), "{name}");
        let frame = session.tick(16.0).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            frame.repainted() && !session.list.commands().is_empty(),
            "{name}"
        );
        assert!(session.list.is_balanced(), "{name}");
    }
}
