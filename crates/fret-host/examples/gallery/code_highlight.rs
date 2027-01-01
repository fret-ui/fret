//! Gallery syntax palette and GPU captures for the web demos.

use std::{fs, path::Path, sync::Arc};

use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    Direction, PointerButton, PointerId, UiTree, UiValue, input::PointerPhase,
    layout::ViewportMetrics, observe::SnapshotMode, paint::PaintCache, text::TextLayoutCache,
};
use fret_data::{
    ColorScheme, DataStore, SurfaceEnvironment,
    patch::{
        CustomTagSpec, EnvironmentScope, MountOptions, VirtualAdapterError, VirtualAdapters,
        VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualKeyOracle, VirtualRevision,
        VirtualWindowItem, VirtualWindowSnapshot,
    },
    schema::{AdapterDescriptor, AdapterTopology},
};
use fret_editor::EditorTheme;
use fret_render::{Color, DrawList, UiSurface};

use super::{GalleryTheme, Result, package, render_draw_list_png};

#[derive(Clone, Copy)]
enum Scope {
    Gutter,
    Comment,
    Keyword,
    Attribute,
    Type,
    TokenQuery,
    String,
    Number,
    Operator,
    Punctuation,
}

fn scope_color(scope: Scope, theme: GalleryTheme) -> Color {
    let rgb = match theme {
        GalleryTheme::Dark
        | GalleryTheme::Zinc
        | GalleryTheme::Blue
        | GalleryTheme::Rose
        | GalleryTheme::Amber => match scope {
            Scope::Gutter => [152, 152, 162],
            Scope::Comment => [168, 168, 178],
            Scope::Keyword => [210, 175, 255],
            Scope::Attribute => [243, 188, 135],
            Scope::Type => [166, 211, 245],
            Scope::TokenQuery => [168, 223, 207],
            Scope::String => [169, 214, 162],
            Scope::Number => [243, 188, 150],
            Scope::Operator => [177, 197, 235],
            Scope::Punctuation => [184, 184, 194],
        },
        GalleryTheme::Light | GalleryTheme::Pine => match scope {
            Scope::Gutter => [96, 104, 116],
            Scope::Comment => [90, 106, 128],
            Scope::Keyword => [124, 58, 237],
            Scope::Attribute => [180, 83, 9],
            Scope::Type => [29, 78, 216],
            Scope::TokenQuery => [15, 118, 110],
            Scope::String => [21, 128, 61],
            Scope::Number => [194, 65, 12],
            Scope::Operator => [51, 65, 85],
            Scope::Punctuation => [82, 82, 91],
        },
        GalleryTheme::HighContrast => match scope {
            Scope::Gutter => [212, 212, 212],
            Scope::Comment => [212, 212, 212],
            Scope::Keyword | Scope::Attribute => [255, 223, 107],
            Scope::Type | Scope::TokenQuery => [126, 245, 196],
            Scope::String | Scope::Number => [253, 186, 116],
            Scope::Operator | Scope::Punctuation => [255, 255, 255],
        },
    };
    Color::from_srgb8(rgb[0], rgb[1], rgb[2], 255)
}

/// Loads the raw `@fret(1)` source text for a story relative path under `registries/stories/src/`.
pub(super) fn load_story_source(rel_path: &str) -> Option<String> {
    let path = package::registries_dir().join("stories/src").join(rel_path);
    fs::read_to_string(path).ok()
}

fn gutter_divider_color(theme: GalleryTheme) -> Color {
    let rgb = match theme {
        GalleryTheme::Dark => [56, 56, 62],
        GalleryTheme::Zinc => [48, 54, 61],
        GalleryTheme::Blue => [39, 56, 84],
        GalleryTheme::Rose => [61, 38, 50],
        GalleryTheme::Amber => [61, 49, 33],
        GalleryTheme::Light => [218, 218, 224],
        GalleryTheme::Pine => [198, 210, 202],
        GalleryTheme::HighContrast => [255, 255, 255],
    };
    Color::from_srgb8(rgb[0], rgb[1], rgb[2], 255)
}

pub(super) fn code_base_ink(theme: GalleryTheme) -> Color {
    let rgb = match theme {
        GalleryTheme::Dark => [244, 244, 245],
        GalleryTheme::Zinc => [240, 246, 252],
        GalleryTheme::Blue => [248, 250, 252],
        GalleryTheme::Rose => [253, 242, 246],
        GalleryTheme::Amber => [254, 252, 232],
        GalleryTheme::Light => [24, 24, 27],
        GalleryTheme::Pine => [22, 34, 28],
        GalleryTheme::HighContrast => [255, 255, 255],
    };
    Color::from_srgb8(rgb[0], rgb[1], rgb[2], 255)
}

#[cfg(test)]
pub(super) fn all_scope_colors(theme: GalleryTheme) -> Vec<(&'static str, Color)> {
    [
        ("Gutter", Scope::Gutter),
        ("Comment", Scope::Comment),
        ("Keyword", Scope::Keyword),
        ("Attribute", Scope::Attribute),
        ("Type", Scope::Type),
        ("TokenQuery", Scope::TokenQuery),
        ("String", Scope::String),
        ("Number", Scope::Number),
        ("Operator", Scope::Operator),
        ("Punctuation", Scope::Punctuation),
    ]
    .into_iter()
    .map(|(name, scope)| (name, scope_color(scope, theme)))
    .collect()
}

pub(super) fn editor_theme(theme: GalleryTheme, background: Color) -> EditorTheme {
    let base = match theme {
        GalleryTheme::Light | GalleryTheme::Pine => EditorTheme::light(),
        GalleryTheme::HighContrast => EditorTheme::high_contrast(),
        _ => EditorTheme::dark(),
    };
    let ink = |scope| scope_color(scope, theme);
    base.with(|t| {
        t.background = background;
        t.gutter_background = background;
        t.gutter_divider = gutter_divider_color(theme);
        t.minimap.background = background;
        t.minimap.divider = t.gutter_divider;
        t.foreground = code_base_ink(theme);
        t.line_number = ink(Scope::Gutter);
        t.line_number_active = t.foreground;
        t.fold_chevron = t.line_number;
        t.fold_chevron_active = t.foreground;
        t.syntax_comment = ink(Scope::Comment);
        t.syntax_keyword = ink(Scope::Keyword);
        t.syntax_directive = ink(Scope::Attribute);
        t.syntax_type = ink(Scope::Type);
        t.syntax_token_ref = ink(Scope::TokenQuery);
        t.syntax_string = ink(Scope::String);
        t.syntax_number = ink(Scope::Number);
        t.syntax_operator = ink(Scope::Operator);
        t.syntax_punctuation = ink(Scope::Punctuation);
        t.syntax_identifier = t.foreground;
    })
}

#[derive(Debug)]
struct TraceOracle;

impl VirtualKeyOracle for TraceOracle {
    fn revision(&self) -> VirtualRevision {
        VirtualRevision {
            generation: 1,
            revision: 1,
        }
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> std::result::Result<Option<fret_data::ValueKey>, VirtualAdapterError> {
        if revision != self.revision() {
            return Err(VirtualAdapterError::StaleRevision);
        }
        Ok((axis == VirtualAxis::Row && index < 10_000)
            .then_some(fret_data::ValueKey::U64(index as u64)))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &fret_data::ValueKey,
    ) -> std::result::Result<Option<usize>, VirtualAdapterError> {
        if revision != self.revision() {
            return Err(VirtualAdapterError::StaleRevision);
        }
        match (axis, key) {
            (VirtualAxis::Row, fret_data::ValueKey::U64(index)) if (*index as usize) < 10_000 => {
                Ok(Some(*index as usize))
            }
            _ => Ok(None),
        }
    }
}

fn preset_tags() -> Vec<CustomTagSpec> {
    let mut tags = CONTROL_TAGS.to_vec();
    tags.push(
        CustomTagSpec::new("trace_viewport", &[])
            .with_sandbox_tag(fret_data::SandboxTags::BOX)
            .with_authoring_descriptor(|| {
                let mut descriptor = CustomTagSpec::new("unused", &[])
                    .try_descriptor("playground", 1, "playground.virtual")
                    .unwrap();
                descriptor.key = "trace_viewport".into();
                descriptor.adapters.push(AdapterDescriptor {
                    id: "trace_rows".into(),
                    viewport: "root".into(),
                    topology: AdapterTopology::Fixed,
                    capacity: 32,
                    dimensions: 1,
                    row_type: Some("String".into()),
                    cell_type: None,
                    writable_fields: Default::default(),
                    reset: "playground.reset".into(),
                    lease: "playground.lease".into(),
                });
                descriptor
            }),
    );
    tags
}

fn preset_virtual_adapters() -> VirtualAdapters {
    let mut adapters = VirtualAdapters::default();
    let revision = VirtualRevision {
        generation: 1,
        revision: 1,
    };
    let rows = VirtualAxisWindow {
        count: 10_000,
        visible: 0..20,
        sticky: Vec::new(),
        pinned: Vec::new(),
        sizes: VirtualAxisSize::Fixed(26.0),
    };
    let items = (0..22).map(|i| VirtualWindowItem {
        row: i,
        column: None,
        value: UiValue::from(format!("{:05}  ·  Signal recorded", i + 1)),
        fields: Vec::new(),
    });
    let snapshot =
        VirtualWindowSnapshot::new(revision, Arc::new(TraceOracle), rows, None, items).unwrap();
    adapters.insert("trace_rows", snapshot).unwrap();
    adapters
}

/// Render web proofs to a staging directory without modifying site assets.
pub(super) fn capture_site(out_dir: &Path) -> Result<()> {
    let checks = out_dir.join("checks");
    fs::create_dir_all(&checks)?;
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu {
        return Err("site captures require a hardware adapter".into());
    }
    println!("Site capture GPU {} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
    renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::MAX);
    let mut fonts = super::showcase_fonts(true);
    let mut capture = WebCapture {
        device: &device,
        queue: &queue,
        renderer: &mut renderer,
        text_cache: &mut fonts,
        playground_adapters: false,
    };
    let demos = package::repository().join("site/demos");
    let gallery = demos.join("gallery");
    for name in [
        "app",
        "studio",
        "game_hud",
        "scroll_motion",
        "localization_rtl",
    ] {
        let blueprint = fret_data::UiBlueprint::from_package_files(
            "",
            [
                ("fret.toml".into(), fs::read(gallery.join("story.toml"))?),
                (
                    "story.fret".into(),
                    fs::read(gallery.join(format!("stories/{name}.fret")))?,
                ),
                (
                    "locales/en.ftl".into(),
                    fs::read(gallery.join("stories/locales/en.ftl"))?,
                ),
            ],
        )?;
        let compiled = blueprint.compile(CONTROL_TAGS)?;
        let screen = UiSurface::Offscreen {
            width: 888.0,
            height: 431.0,
            scale_factor: 1.0,
        };
        for (suffix, theme) in APPEARANCES {
            let path = if suffix == "dark" {
                out_dir.join(format!("{name}.png"))
            } else {
                checks.join(format!("{name}-{suffix}.png"))
            };
            capture.render(&compiled, screen, theme, WebState::default(), &path)?;
        }
        if name == "localization_rtl" {
            capture.render(
                &compiled,
                screen,
                GalleryTheme::Dark,
                WebState {
                    rtl: true,
                    clicks: &["Confirm"],
                    expected: &["Confirmed"],
                },
                &checks.join("itinerary-rtl.png"),
            )?;
        }
    }
    for name in ["nova-themes", "dual-skin"] {
        let source = fs::read_to_string(demos.join(format!("playground/presets/{name}.fret")))?;
        let blueprint = fret_data::blueprint::parse_blueprint_with_tags(&source, CONTROL_TAGS)?;
        let compiled = blueprint.compile(CONTROL_TAGS)?;
        for (suffix, theme) in APPEARANCES {
            for scale_factor in [1.0, 2.0] {
                let screen = UiSurface::Offscreen {
                    width: 640.0,
                    height: 520.0,
                    scale_factor,
                };
                let path = if scale_factor == 2.0 && suffix != "contrast" {
                    out_dir.join(format!("{name}-{suffix}.png"))
                } else {
                    checks.join(format!("{name}-{suffix}-{scale_factor}x.png"))
                };
                capture.render(&compiled, screen, theme, WebState::default(), &path)?;
                if name == "nova-themes" && scale_factor == 1.0 {
                    let (clicks, expected): (&[&str], &[&str]) = match theme {
                        GalleryTheme::Dark => (
                            &[
                                "Comfortable",
                                "Pill",
                                "Rose",
                                "Local",
                                "Automatic backups",
                                "Back up now",
                            ],
                            &["36dp", "999dp", "Rose", "Local backup", "100%"],
                        ),
                        GalleryTheme::Light => (
                            &["Compact", "Sharp", "Amber", "Pine", "Local"],
                            &["28dp", "2dp", "Pine", "42%"],
                        ),
                        _ => (
                            &["Comfortable", "Pill", "Monochrome"],
                            &["36dp", "999dp", "Monochrome"],
                        ),
                    };
                    capture.render(
                        &compiled,
                        screen,
                        theme,
                        WebState {
                            clicks,
                            expected,
                            ..Default::default()
                        },
                        &checks.join(format!("nova-selected-{suffix}.png")),
                    )?;
                }
            }
        }
    }
    Ok(())
}

const APPEARANCES: [(&str, GalleryTheme); 3] = [
    ("dark", GalleryTheme::Dark),
    ("light", GalleryTheme::Light),
    ("contrast", GalleryTheme::HighContrast),
];

pub(super) fn capture_playground_presets(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    text_cache: &mut TextLayoutCache,
    out_dir: &Path,
) -> Result<()> {
    let presets_dir = package::repository().join("site/demos/playground/presets");
    let tags = preset_tags();
    let screen = UiSurface::Offscreen {
        width: 640.0,
        height: 520.0,
        scale_factor: 2.0,
    };
    let mut capture = WebCapture {
        device,
        queue,
        renderer,
        text_cache,
        playground_adapters: true,
    };
    for name in [
        "game-hud",
        "focus-draft",
        "backdrop-blur",
        "dual-skin",
        "nova-themes",
        "virtual-list",
    ] {
        let source = fs::read_to_string(presets_dir.join(format!("{name}.fret")))?;
        let blueprint = fret_data::blueprint::parse_blueprint_with_tags(&source, &tags)?;
        let compiled = blueprint.compile(&tags)?;
        for (suffix, theme) in &APPEARANCES[..2] {
            let path = out_dir.join(format!("preset-{name}-{suffix}.png"));
            capture.render(&compiled, screen, *theme, WebState::default(), &path)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct WebState<'a> {
    rtl: bool,
    clicks: &'a [&'a str],
    expected: &'a [&'a str],
}

struct WebCapture<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    renderer: &'a mut fret_wgpu::WgpuUiRenderer,
    text_cache: &'a mut TextLayoutCache,
    playground_adapters: bool,
}

impl WebCapture<'_> {
    fn render(
        &mut self,
        compiled: &Arc<fret_data::patch::CompiledModule>,
        screen: UiSurface,
        theme: GalleryTheme,
        state: WebState<'_>,
        path: &Path,
    ) -> Result<()> {
        let Self {
            device,
            queue,
            renderer,
            text_cache,
            playground_adapters,
        } = self;
        let (width, height) = screen.logical_size();
        let viewport = ViewportMetrics::new([width, height]);
        let scale = screen.scale_factor();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        if state.rtl {
            store.set_system_locale(Some("ar"), Direction::Rtl);
        }
        if *playground_adapters {
            let shield = store.path("demo.shield_max");
            let _ = store.set(shield, UiValue::I64(100));
        }
        let mut controls = BaseRuntime::default();
        let mut env = SurfaceEnvironment::new(viewport, scale, scale);
        env.color_scheme = Some(if matches!(theme, GalleryTheme::Light) {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        });
        env.high_contrast = matches!(theme, GalleryTheme::HighContrast);
        let mut mount = compiled.mount(
            &mut tree,
            &mut store,
            "Demo",
            MountOptions::default().with(|options| {
                options.track_changes = true;
                options.environment = EnvironmentScope::Initial(env);
                options.virtual_adapters = playground_adapters.then(preset_virtual_adapters);
            }),
        )?;
        controls.attach(&mut tree, &mut store, &mount)?;
        let root = mount.root();
        let mut paint_cache = PaintCache::new();
        let mut draw_list = DrawList::new();
        let mut step =
            |tree: &mut UiTree, store: &mut DataStore, controls: &mut BaseRuntime, elapsed| {
                let input =
                    fret_data::frame::SurfaceFrameInput::new(root, viewport, scale, elapsed)
                        .for_surface(screen);
                let mut runtime = fret_base::UiSurfaceRuntime::new(
                    fret_data::frame::SurfaceFrame {
                        tree,
                        store,
                        text: text_cache,
                        paint_cache: &mut paint_cache,
                        draw_list: &mut draw_list,
                    },
                    controls,
                );
                // Publish authored press handlers in the same turn as the browser player.
                runtime.frame.tree.admit_anim_frame_requests(root);
                runtime.set_frame_metrics(input);
                let _ = runtime.publish([&mut mount], |_, _, _, _| {})?;
                runtime.finish(input, |input, tree, text| {
                    input.layout(tree, text);
                    None
                })
            };
        step(&mut tree, &mut store, &mut controls, 0.0)?;
        for &label in state.clicks {
            let rect = tree
                .snapshot(SnapshotMode::Public)
                .nodes()
                .iter()
                .find(|n| n.semantics().label.as_deref() == Some(label))
                .and_then(|n| tree.visual_bounds(n.id()))
                .ok_or_else(|| format!("missing web control {label}"))?;
            let point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                controls.dispatch(
                    &mut tree,
                    &mut store,
                    root,
                    phase.at(PointerId::Mouse, point),
                    Default::default(),
                );
                step(&mut tree, &mut store, &mut controls, 0.0)?;
            }
            step(&mut tree, &mut store, &mut controls, 0.2)?;
        }
        if !state.expected.is_empty() {
            let snapshot = tree.snapshot(SnapshotMode::Public);
            for &expected in state.expected {
                if !snapshot.nodes().iter().any(|node| {
                    tree.text_content(node.id())
                        .is_some_and(|s| s.as_str() == expected)
                }) {
                    return Err(format!(
                        "{}: missing {expected} after {:?}",
                        path.display(),
                        state.clicks
                    )
                    .into());
                }
            }
        }
        let (stats, missing) = render_draw_list_png(
            device, queue, renderer, &draw_list, text_cache, screen, path,
        )?;
        println!(
            "captured {} (draws={}, missing_glyphs={missing})",
            path.display(),
            stats.draw_calls
        );
        Ok(())
    }
}
