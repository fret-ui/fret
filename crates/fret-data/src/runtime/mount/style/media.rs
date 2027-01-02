//! Projects texture, icon, and compositing payloads.

use fret_core::{NodeId, NodeKind, TextureResolution, UiTree};
use fret_loader::schema::{
    BuiltinProp, FitKeyword, NineSliceAxisKeyword, SamplingKeyword, insets_record,
};
use fret_render::{AxisStretchMode, Color, TextureFit};

use super::super::{
    Binding, BundleError, FretBundle, paint,
    resources::{BackgroundImage, NodeTextures, TextureSample, TextureSource, ready_texture},
    tree_error, vm,
};
use super::{
    Inputs,
    computed::PixelUnits,
    props::{enum_value, number, variant},
};
use crate::asset::AssetUri;
use smol_str::SmolStr;

fn published_textures<'a>(input: &Inputs<'a>) -> Option<&'a NodeTextures> {
    let node = input.mount.bundle.nodes.get(input.node?)?.node;
    input
        .mount
        .bundle
        .lifecycle
        .tables
        .published_textures
        .get(&node)
}

fn resolved_image(
    input: &Inputs<'_>,
    value: vm::ValueRef<'_>,
    tree: &vm::Scratch<'_>,
    cached: Option<&TextureSample>,
) -> Option<TextureSample> {
    if let Some(id) = value.as_asset() {
        return image_sample(input, id);
    }
    if input.layer.is_some() || input.mount.bundle.sandbox.is_some() {
        return None;
    }
    let raw = value
        .as_text()?
        .resolve(tree, input.image().0.text_bytes())?;
    if raw.is_empty() {
        return None;
    }
    if let Some(TextureSource::Dynamic(prev_uri)) = cached.map(|sample| &sample.source)
        && raw == prev_uri.as_str()
    {
        return input
            .mount
            .resolve_dynamic_uri(input.store(), prev_uri.clone());
    }
    let uri = AssetUri::new(raw).ok()?;
    input
        .mount
        .resolve_dynamic_uri(input.store(), SmolStr::new(uri.as_str()))
}

fn image_sample(input: &Inputs<'_>, id: u32) -> Option<TextureSample> {
    let (bundle, _) = input.image();
    input.mount.resolve_image(
        bundle,
        input
            .layer
            .is_none()
            .then_some(&input.image.pools.texture_paths),
        input.store(),
        id,
    )
}

struct SpriteProjection {
    texture: fret_render::TextureId,
    uv: fret_render::UvRect,
    nine_slice: Option<fret_render::NineSliceInsets>,
    inset_scale: Option<f32>,
    nine_slice_style: Option<fret_render::NineSliceStyle>,
    radial_fill: Option<Option<f32>>,
    radial_start_angle: f32,
    radial_clockwise: bool,
}

impl Default for SpriteProjection {
    fn default() -> Self {
        Self {
            texture: fret_render::TextureId(0),
            uv: fret_render::UvRect::FULL,
            nine_slice: None,
            inset_scale: None,
            nine_slice_style: None,
            radial_fill: None,
            radial_start_angle: 0.0,
            radial_clockwise: true,
        }
    }
}

#[derive(Default)]
struct TextureResourceProjection {
    primary: Option<StoreTextureBinding>,
    fallback_texture: Option<Option<fret_render::TextureId>>,
    fallback_color: Option<Option<fret_render::Color>>,
}

enum StoreTextureUri {
    Bundle { bundle: FretBundle, path: u32 },
    Dynamic(SmolStr),
}

struct StoreTextureBinding {
    uri: StoreTextureUri,
    resolution: TextureResolution,
}

impl StoreTextureBinding {
    fn from_sample(bundle: &FretBundle, sample: &TextureSample) -> Option<Self> {
        let resolution = sample.published_resolution()?;
        // Store-backed samples use the verified, canonical asset path. Keep
        // its string pool alive through staging and publication.
        let uri = match &sample.source {
            TextureSource::Asset(id) => StoreTextureUri::Bundle {
                bundle: bundle.clone(),
                path: bundle.asset(*id)?.path_id,
            },
            TextureSource::Dynamic(uri) => StoreTextureUri::Dynamic(uri.clone()),
        };
        Some(Self { uri, resolution })
    }

    fn uri(&self) -> Option<&str> {
        match &self.uri {
            StoreTextureUri::Bundle { bundle, path } => bundle.string(*path),
            StoreTextureUri::Dynamic(uri) => Some(uri.as_str()),
        }
    }
}

const MEDIA_NINE_SLICE_STYLE: u16 = 1 << 0;
const MEDIA_RADIAL_FILL: u16 = 1 << 1;
const MEDIA_BG_IMAGE: u16 = 1 << 2;
const MEDIA_COLOR_MATRIX: u16 = 1 << 3;
const MEDIA_BACKDROP_SATURATION: u16 = 1 << 4;
const MEDIA_FALLBACK_TEXTURE: u16 = 1 << 5;
const MEDIA_FALLBACK_COLOR: u16 = 1 << 6;
const MEDIA_INLINE_ICON: u16 = 1 << 7;
const MEDIA_TEXTURE_RESOLUTION: u16 = 1 << 8;

pub(super) struct MediaProjection {
    pub(super) textures: NodeTextures,
    sprite: Option<SpriteProjection>,
    sprite_has_source: bool,
    sprite_fit: fret_render::TextureFit,
    inline_icon: paint::InlineIcon,
    texture_resource: TextureResourceProjection,
    bg_image: Option<(fret_render::TextureId, BackgroundImage)>,
    viewport: Option<(NodeKind, f32)>,
    color_matrix: Option<Option<fret_render::ColorMatrix>>,
    backdrop_saturation: Option<f32>,
}

impl MediaProjection {
    pub(super) fn new(kind: &NodeKind) -> Self {
        let is_sprite = matches!(kind, NodeKind::Sprite { .. });
        Self {
            textures: NodeTextures::default(),
            sprite: is_sprite.then(SpriteProjection::default),
            sprite_has_source: is_sprite,
            sprite_fit: TextureFit::Fill,
            inline_icon: paint::InlineIcon::default(),
            texture_resource: TextureResourceProjection::default(),
            bg_image: None,
            viewport: matches!(kind, NodeKind::Viewport { .. }).then(|| (kind.clone(), 1.0)),
            color_matrix: None,
            backdrop_saturation: None,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.textures.is_empty()
            && self.sprite.is_none()
            && !self.inline_icon.has_icon()
            && self.texture_resource.fallback_texture.is_none()
            && self.texture_resource.fallback_color.is_none()
            && self.texture_resource.primary.is_none()
            && self.bg_image.is_none()
            && self.viewport.is_none()
            && self.color_matrix.is_none()
            && self.backdrop_saturation.is_none()
    }

    pub(super) fn has_background_image(&self) -> bool {
        self.bg_image.is_some()
    }

    fn project_sprite_source(
        &mut self,
        prop: BuiltinProp,
        input: &Inputs<'_>,
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
        tag: &str,
    ) {
        let optional = tag == "image";
        self.textures.optional_sprite = optional;
        self.textures.has_source_prop = true;
        let texture = self.project_primary_texture(prop, input, value, tree);
        if !optional || texture.is_some() || self.texture_resource.primary.is_some() {
            self.sprite_has_source = true;
            self.sprite.get_or_insert_default().texture =
                texture.unwrap_or(fret_render::TextureId(0));
        } else {
            self.sprite_has_source = false;
        }
    }

    pub(super) fn project_asset(
        &mut self,
        prop: BuiltinProp,
        value: vm::ValueRef<'_>,
        bundle: &FretBundle,
        input: &Inputs<'_>,
        tree: &vm::Scratch<'_>,
        tag: &str,
    ) {
        if !matches!(tag, "image" | "icon" | "sprite" | "nine_slice") {
            return;
        }
        if prop != BuiltinProp::Icon {
            self.project_sprite_source(prop, input, value, tree, tag);
            return;
        }
        self.textures.primary = None;
        self.texture_resource.primary = None;
        let asset = value
            .as_asset()
            .and_then(|id| bundle.asset(id))
            .filter(|asset| asset.kind == 1);
        if let Some(texture) =
            asset.and_then(|asset| input.mount.host.inputs.textures.get(&asset.digest).copied())
        {
            self.sprite_has_source = true;
            self.sprite.get_or_insert_default().texture = texture;
            self.inline_icon.asset = None;
        } else {
            self.sprite_has_source = false;
            self.sprite = None;
            self.inline_icon.asset = asset
                .and_then(|asset| input.mount.host.inputs.icons.get(&asset.digest))
                .cloned();
        }
    }

    pub(super) fn project_icon(
        &mut self,
        prop: BuiltinProp,
        value: vm::ValueRef<'_>,
        input: &Inputs<'_>,
        tree: &vm::Scratch<'_>,
        node: NodeId,
        units: PixelUnits,
    ) {
        use BuiltinProp::*;
        match prop {
            Path => {
                let path = value
                    .as_text()
                    .and_then(|text| text.resolve(tree, input.image().0.text_bytes()));
                if let Some(name) = path.and_then(|path| path.strip_prefix("icon://")) {
                    if super::super::resources::validate_icon_name(name).is_err() {
                        self.inline_icon.asset = None;
                        self.inline_icon.read_path(None, tree.tree().kind(node));
                        return;
                    }
                    self.inline_icon.path = None;
                    self.inline_icon.name = Some(
                        input
                            .mount
                            .bundle
                            .lifecycle
                            .tables
                            .published_icons
                            .get(&node)
                            .filter(|sample| sample.name == name)
                            .map_or_else(|| name.into(), |sample| sample.name.clone()),
                    );
                    self.inline_icon.asset = input
                        .store()
                        .icon(name)
                        .or_else(|| input.mount.host.inputs.named_icons.get(name))
                        .cloned();
                } else {
                    if self.inline_icon.name.is_some() {
                        self.inline_icon.asset = None;
                    }
                    self.inline_icon.read_path(path, tree.tree().kind(node));
                }
            }
            ViewBox => {
                self.inline_icon.overrides.view_box = (|| {
                    let x = number(value.field(0)?)?;
                    let y = number(value.field(1)?)?;
                    let w = number(value.field(2)?)?;
                    let h = number(value.field(3)?)?;
                    (w > 0.0 && h > 0.0 && (x + w).is_finite() && (y + h).is_finite())
                        .then(|| fret_render::Rect::new(x, y, w, h))
                })();
            }
            StrokeWidth => self.inline_icon.overrides.stroke_width = units.value_pixels(value),
            FillRule => self.inline_icon.overrides.even_odd = Some(variant(value, "evenodd")),
            StrokeLinecap => {
                use fret_render::StrokeLineCap as Cap;
                self.inline_icon.overrides.cap = enum_value(
                    value,
                    &[
                        ("butt", Cap::Butt),
                        ("round", Cap::Round),
                        ("square", Cap::Square),
                    ],
                );
            }
            StrokeLinejoin => {
                use fret_render::StrokeLineJoin as Join;
                self.inline_icon.overrides.join = enum_value(
                    value,
                    &[
                        ("miter", Join::Miter),
                        ("round", Join::Round),
                        ("bevel", Join::Bevel),
                    ],
                );
            }
            _ => {}
        }
    }

    pub(super) fn project_fit(&mut self, value: vm::ValueRef<'_>) {
        let Some(fit) = value.as_u64().and_then(FitKeyword::from_hash) else {
            return;
        };
        let fit = match fit {
            FitKeyword::Contain => TextureFit::Contain,
            FitKeyword::Cover => TextureFit::Cover,
            FitKeyword::Fill | FitKeyword::Stretch => TextureFit::Fill,
            FitKeyword::ScaleDown => TextureFit::ScaleDown,
        };
        if let Some((NodeKind::Viewport { fit: current, .. }, _)) = &mut self.viewport {
            *current = fit;
        } else {
            self.sprite_fit = fit;
        }
    }

    pub(super) fn project_fallback_texture(
        &mut self,
        input: &Inputs<'_>,
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
    ) {
        let cached = published_textures(input).and_then(|textures| textures.fallback.as_ref());
        let sample = resolved_image(input, value, tree, cached);
        self.texture_resource.fallback_texture = Some(
            sample
                .as_ref()
                .and_then(|sample| ready_texture(sample.resolution)),
        );
        self.textures.fallback = sample.filter(|_| input.layer.is_none());
    }

    pub(super) fn project_fallback_color(&mut self, value: vm::ValueRef<'_>) {
        self.texture_resource.fallback_color = Some(value.as_color());
    }

    fn project_primary_texture(
        &mut self,
        prop: BuiltinProp,
        input: &Inputs<'_>,
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
    ) -> Option<fret_render::TextureId> {
        let cached = published_textures(input)
            .and_then(|textures| textures.primary.as_ref().map(|(_, s)| s));
        let sample = resolved_image(input, value, tree, cached);
        let ready = sample
            .as_ref()
            .and_then(|sample| ready_texture(sample.resolution));
        self.texture_resource.primary = sample
            .as_ref()
            .and_then(|sample| StoreTextureBinding::from_sample(input.image().0, sample));
        self.textures.primary = sample
            .filter(|_| input.layer.is_none())
            .map(|sample| (prop, sample));
        ready
    }

    pub(super) fn project_texture(
        &mut self,
        input: &Inputs<'_>,
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
        tag: &str,
    ) {
        if self.viewport.is_some() {
            let texture = self.project_primary_texture(BuiltinProp::Texture, input, value, tree);
            if let Some((
                NodeKind::Viewport {
                    texture: current, ..
                },
                _,
            )) = &mut self.viewport
            {
                *current = texture;
            }
        } else {
            self.project_sprite_source(BuiltinProp::Texture, input, value, tree, tag);
        }
    }

    pub(super) fn project_uv(&mut self, value: vm::ValueRef<'_>) {
        let uv = (|| {
            Some(fret_render::UvRect {
                u0: number(value.field(0)?)?,
                v0: number(value.field(1)?)?,
                u1: number(value.field(2)?)?,
                v1: number(value.field(3)?)?,
            })
        })()
        .unwrap_or(fret_render::UvRect::FULL);
        self.textures.sprite_uv = uv;
        if let Some((NodeKind::Viewport { uv: current, .. }, _)) = &mut self.viewport {
            *current = uv;
        } else {
            self.sprite.get_or_insert_default().uv = uv;
        }
    }

    pub(super) fn project_interactive(&mut self, value: vm::ValueRef<'_>) {
        if let Some((NodeKind::Viewport { interactive, .. }, _)) = &mut self.viewport {
            *interactive = value.as_bool().unwrap_or_default();
        }
    }

    pub(super) fn project_stretch_shrink(&mut self, value: vm::ValueRef<'_>) {
        if let Some((_, shrink)) = &mut self.viewport {
            *shrink = number(value).unwrap_or(1.0);
        }
    }

    pub(super) fn project_nine_slice(
        &mut self,
        value: vm::ValueRef<'_>,
        units: PixelUnits,
        is_rtl: bool,
    ) {
        let inset = |value: vm::ValueRef<'_>| units.value_pixels(value).or_else(|| number(value));
        if self.viewport.is_some() {
            return;
        }
        let sprite = self.sprite.get_or_insert_default();
        if value.is_null() == Ok(true) {
            sprite.nine_slice = None;
        } else if let Some(all) = inset(value) {
            sprite.nine_slice = Some(fret_render::NineSliceInsets::all(all));
        } else if value.len() == Some(4) {
            let edges = if value.is_list_or_tuple() {
                match (
                    value.field(0).and_then(inset),
                    value.field(1).and_then(inset),
                    value.field(2).and_then(inset),
                    value.field(3).and_then(inset),
                ) {
                    (Some(left), Some(top), Some(right), Some(bottom)) => {
                        Some((left, top, right, bottom))
                    }
                    _ => None,
                }
            } else {
                match (
                    value.field(insets_record::START).and_then(inset),
                    value.field(insets_record::TOP).and_then(inset),
                    value.field(insets_record::END).and_then(inset),
                    value.field(insets_record::BOTTOM).and_then(inset),
                ) {
                    (Some(start), Some(top), Some(end), Some(bottom)) => {
                        let (left, right) = if is_rtl { (end, start) } else { (start, end) };
                        Some((left, top, right, bottom))
                    }
                    _ => None,
                }
            };
            if let Some((left, top, right, bottom)) = edges {
                sprite.nine_slice = Some(fret_render::NineSliceInsets {
                    left,
                    top,
                    right,
                    bottom,
                    inset_scale: sprite.inset_scale.unwrap_or(1.0),
                });
            }
        }
    }

    pub(super) fn project_inset_scale(&mut self, value: vm::ValueRef<'_>) {
        if self.viewport.is_none() {
            self.sprite.get_or_insert_default().inset_scale = number(value).filter(|n| *n > 0.0);
        }
    }

    pub(super) fn project_nine_slice_axis(
        &mut self,
        value: vm::ValueRef<'_>,
        horizontal: bool,
        bundle: &FretBundle,
        tree: &vm::Scratch<'_>,
    ) {
        let mode = value
            .as_u64()
            .and_then(NineSliceAxisKeyword::from_hash)
            .or_else(|| {
                let name = value.as_text()?.resolve(tree, bundle.text_bytes())?;
                NineSliceAxisKeyword::from_name(if name == "tile-fit" { "tile_fit" } else { name })
            });
        if self.viewport.is_none()
            && let Some(mode) = mode
        {
            let mode = match mode {
                NineSliceAxisKeyword::Stretch => AxisStretchMode::Stretch,
                NineSliceAxisKeyword::Tile => AxisStretchMode::Tile,
                NineSliceAxisKeyword::TileFit => AxisStretchMode::TileFit,
            };
            let style = self
                .sprite
                .get_or_insert_default()
                .nine_slice_style
                .get_or_insert_default();
            if horizontal {
                style.horizontal_stretch = mode;
            } else {
                style.vertical_stretch = mode;
            }
        }
    }

    pub(super) fn project_omit_center(&mut self, value: vm::ValueRef<'_>) {
        if self.viewport.is_none()
            && let Some(omit) = value.as_bool()
        {
            self.sprite
                .get_or_insert_default()
                .nine_slice_style
                .get_or_insert_default()
                .omit_center = omit;
        }
    }

    pub(super) fn project_radial_fill(&mut self, value: vm::ValueRef<'_>) {
        if self.viewport.is_some() {
            return;
        }
        let sprite = self.sprite.get_or_insert_default();
        if value.is_null() == Ok(true) {
            sprite.radial_fill = Some(None);
        } else if let Some(amount) = number(value) {
            sprite.radial_fill = Some(Some(amount));
        }
    }

    pub(super) fn project_radial_start(&mut self, value: vm::ValueRef<'_>) {
        if self.viewport.is_none()
            && let Some(angle) = number(value)
        {
            self.sprite.get_or_insert_default().radial_start_angle = angle;
        }
    }

    pub(super) fn project_radial_clockwise(&mut self, value: vm::ValueRef<'_>) {
        if self.viewport.is_none()
            && let Some(clockwise) = value.as_bool()
        {
            self.sprite.get_or_insert_default().radial_clockwise = clockwise;
        }
    }

    pub(super) fn project_background_image(
        &mut self,
        bundle: &FretBundle,
        binding: Option<Binding>,
        input: &Inputs<'_>,
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
        units: PixelUnits,
    ) {
        if let Some(binding) = binding.filter(|binding| binding.pool == 4)
            && let Some(desc) = bundle.bg_image_template(binding.handle)
        {
            let sample = image_sample(input, desc.asset_id());
            if let Some(sample) = sample {
                let premultiplied = if let Some((schema, slot)) = desc.tint().as_token() {
                    input
                        .token(u16::from(schema), slot)
                        .and_then(|(token, _, _)| token.packed())
                        .filter(|token| token.tag == 0)
                        .map(|token| token.words.map(f32::from_bits))
                } else if desc.tint().0 & 0xC000_0000 == 0 {
                    bundle.solid_ink(desc.tint().0)
                } else {
                    None
                };
                let image = BackgroundImage {
                    tint: premultiplied.map_or(Color::WHITE, straight_color),
                    fit: desc.fit(),
                    repeat: desc.repeat(),
                    sampling: desc.sampling(),
                    slice_insets: [
                        desc.slice_top(),
                        desc.slice_bottom(),
                        desc.slice_start(),
                        desc.slice_end(),
                    ],
                };
                self.bg_image = ready_texture(sample.resolution).map(|texture| (texture, image));
                self.textures.background = input.layer.is_none().then_some((sample, image));
            } else {
                self.textures.background = None;
                self.bg_image = None;
            }
        } else if value.is_null() == Ok(true) {
            self.textures.background = None;
            self.bg_image = None;
        } else if value.as_asset().is_some() {
            let cached = published_textures(input)
                .and_then(|textures| textures.background.as_ref().map(|(s, _)| s));
            let sample = resolved_image(input, value, tree, cached);
            let image = BackgroundImage {
                tint: Color::WHITE,
                fit: 0,
                repeat: 0,
                sampling: 0,
                slice_insets: [0.0; 4],
            };
            self.bg_image = sample
                .as_ref()
                .and_then(|sample| ready_texture(sample.resolution))
                .map(|texture| (texture, image));
            self.textures.background = sample
                .filter(|_| input.layer.is_none())
                .map(|sample| (sample, image));
        } else if let Some(count) = value.len() {
            let mut sample = None;
            let mut tint = Color::WHITE;
            let mut fit = 0;
            let mut repeat = 0;
            let mut sampling = 0;
            let mut slice_insets = [0.0; 4];
            for field in (0..count).filter_map(|index| value.field(index)) {
                if field.as_asset().is_some() {
                    let cached = published_textures(input)
                        .and_then(|textures| textures.background.as_ref().map(|(s, _)| s));
                    sample = resolved_image(input, field, tree, cached);
                } else if let Some(color) = field.as_color() {
                    tint = color;
                } else if let Some(mode) = field.as_u64().and_then(FitKeyword::from_hash) {
                    fit = match mode {
                        FitKeyword::Fill | FitKeyword::Stretch => 0,
                        FitKeyword::Contain => 1,
                        FitKeyword::Cover => 2,
                        FitKeyword::ScaleDown => 3,
                    };
                } else if let Some(mode) =
                    enum_value(field, &[("none", 0), ("x", 1), ("y", 2), ("both", 3)])
                {
                    repeat = mode;
                } else if let Some(mode) = field.as_u64().and_then(SamplingKeyword::from_hash) {
                    sampling = u8::from(mode == SamplingKeyword::Nearest);
                } else if let Some(all) = units.value_pixels(field).or_else(|| number(field)) {
                    slice_insets = [all.max(0.0); 4];
                } else if let Some(slice_len) = field.len() {
                    let scalar_edge = |v: vm::ValueRef<'_>| {
                        units
                            .value_pixels(v)
                            .or_else(|| number(v))
                            .unwrap_or(0.0)
                            .max(0.0)
                    };
                    if let Some(names) = input.record_field_names(field.ty()) {
                        let mut insets = [0.0; 4];
                        for (index, name) in names.iter().enumerate() {
                            let Some(v) = field.field(index) else {
                                continue;
                            };
                            let px = scalar_edge(v);
                            match name.as_str() {
                                "top" => insets[0] = px,
                                "bottom" => insets[1] = px,
                                "start" | "left" => insets[2] = px,
                                "end" | "right" => insets[3] = px,
                                "x" => {
                                    insets[2] = px;
                                    insets[3] = px;
                                }
                                "y" => {
                                    insets[0] = px;
                                    insets[1] = px;
                                }
                                _ => {}
                            }
                        }
                        slice_insets = insets;
                    } else if slice_len == 4 {
                        let edge = |index| field.field(index).map(scalar_edge).unwrap_or(0.0);
                        slice_insets = [
                            insets_record::TOP,
                            insets_record::BOTTOM,
                            insets_record::START,
                            insets_record::END,
                        ]
                        .map(edge);
                    }
                }
            }
            let image = BackgroundImage {
                tint,
                fit,
                repeat,
                sampling,
                slice_insets,
            };
            self.bg_image = sample
                .as_ref()
                .and_then(|sample| ready_texture(sample.resolution))
                .map(|texture| (texture, image));
            self.textures.background = sample
                .filter(|_| input.layer.is_none())
                .map(|sample| (sample, image));
        }
    }

    pub(super) fn icon_sample(&self) -> Option<super::super::resources::IconSample> {
        Some(super::super::resources::IconSample {
            name: self.inline_icon.name.clone()?,
            overrides: self.inline_icon.overrides,
        })
    }

    fn resolved_sprite_presentation(
        sprite: &SpriteProjection,
    ) -> (
        Option<fret_render::NineSliceInsets>,
        Option<fret_render::NineSliceStyle>,
        Option<fret_render::SpriteRadialFill>,
    ) {
        let mut nine_slice = sprite.nine_slice;
        if let Some(scale) = sprite.inset_scale {
            nine_slice.get_or_insert_default().inset_scale = scale;
        }
        let radial_fill = sprite
            .radial_fill
            .flatten()
            .filter(|amount| amount.is_finite() && *amount < 1.0)
            .map(|amount| {
                fret_render::SpriteRadialFill::new(
                    amount,
                    sprite.radial_start_angle,
                    sprite.radial_clockwise,
                )
                .sanitized()
            });
        (nine_slice, sprite.nine_slice_style, radial_fill)
    }

    pub(super) fn texture_samples(&self) -> NodeTextures {
        let (sprite_nine_slice, sprite_nine_slice_style, sprite_radial_fill) = self
            .sprite
            .as_ref()
            .map(Self::resolved_sprite_presentation)
            .unwrap_or((None, None, None));
        NodeTextures {
            sprite_fit: self.sprite_fit,
            sprite_nine_slice,
            sprite_nine_slice_style,
            sprite_radial_fill,
            fallback_color: self.texture_resource.fallback_color.flatten(),
            ..self.textures.clone()
        }
    }

    pub(super) fn project_color_matrix(
        &mut self,
        bundle: &FretBundle,
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
    ) {
        if value.is_null() == Ok(true) {
            self.color_matrix = Some(None);
        } else if let Some(text) = value
            .as_text()
            .and_then(|text| text.resolve(tree, bundle.text_bytes()))
            && let Some(matrix) = crate::patch::parse_color_matrix(text)
        {
            self.color_matrix = Some(matrix);
        }
    }

    pub(super) fn project_backdrop_saturation(&mut self, value: vm::ValueRef<'_>) {
        if value.is_null() == Ok(true) {
            self.backdrop_saturation = Some(1.0);
        } else if let Some(sat) = number(value).filter(|&n| n >= 0.0) {
            self.backdrop_saturation = Some(sat);
        }
    }

    pub(super) fn publish(
        self,
        tree: &mut UiTree,
        id: NodeId,
        previous_mask: u16,
    ) -> Result<u16, BundleError> {
        let Self {
            textures,
            sprite,
            sprite_has_source,
            sprite_fit,
            inline_icon,
            texture_resource,
            bg_image,
            viewport,
            color_matrix,
            backdrop_saturation,
        } = self;

        if let Some((kind, shrink)) = viewport {
            if tree.kind(id) != Some(&kind) {
                tree.node_mut(id)
                    .map_err(tree_error)?
                    .set_kind(kind)
                    .map_err(tree_error)?;
            }
            tree.set_viewport_stretch_shrink(id, shrink)
                .map_err(tree_error)?;
        }
        let has_fallback_render = (textures.primary.is_some() || textures.has_source_prop)
            && (texture_resource.fallback_texture.flatten().is_some()
                || texture_resource.fallback_color.flatten().is_some());
        let mut mask = 0u16;
        if inline_icon.has_icon() {
            inline_icon.publish(tree, id)?;
            mask |= MEDIA_INLINE_ICON;
        } else if let Some(sprite) = sprite
            .or_else(|| has_fallback_render.then(SpriteProjection::default))
            .filter(|_| sprite_has_source || has_fallback_render)
        {
            let (nine_slice, nine_slice_style, radial_fill) =
                Self::resolved_sprite_presentation(&sprite);
            let kind = NodeKind::Sprite {
                texture: sprite.texture,
                uv: sprite.uv,
                nine_slice,
            };
            if tree.kind(id) != Some(&kind) {
                tree.node_mut(id)
                    .map_err(tree_error)?
                    .set_kind(kind)
                    .map_err(tree_error)?;
            }
            let _ = tree.set_sprite_fit(id, sprite_fit);
            if let Some(style) = nine_slice_style {
                mask |= MEDIA_NINE_SLICE_STYLE;
                if tree.nine_slice_style(id) != style {
                    tree.set_nine_slice_style(id, style).map_err(tree_error)?;
                }
            } else if previous_mask & MEDIA_NINE_SLICE_STYLE != 0 {
                let default = fret_render::NineSliceStyle::default();
                if tree.nine_slice_style(id) != default {
                    tree.set_nine_slice_style(id, default).map_err(tree_error)?;
                }
            }
            if sprite.radial_fill.is_some() {
                mask |= MEDIA_RADIAL_FILL;
                if tree.sprite_radial_fill(id) != radial_fill {
                    tree.set_sprite_radial_fill(id, radial_fill)
                        .map_err(tree_error)?;
                }
            } else if previous_mask & MEDIA_RADIAL_FILL != 0
                && tree.sprite_radial_fill(id).is_some()
            {
                tree.set_sprite_radial_fill(id, None).map_err(tree_error)?;
            }
        } else if previous_mask & MEDIA_INLINE_ICON != 0
            || matches!(tree.kind(id), Some(NodeKind::Sprite { .. }))
        {
            tree.node_mut(id)
                .map_err(tree_error)?
                .set_kind(NodeKind::Box)
                .map_err(tree_error)?;
        }
        mask |= texture_resource.publish(tree, id, previous_mask)?;
        // A tree-wide texture flush can fill these slots between mount projections.
        if textures.primary.is_some_and(|(_, sample)| !sample.direct) {
            mask |= MEDIA_TEXTURE_RESOLUTION;
        }
        if textures.background.is_some() {
            mask |= MEDIA_BG_IMAGE;
        }
        if let Some((texture, image)) = bg_image {
            mask |= MEDIA_BG_IMAGE;
            image.publish(tree, id, texture);
        } else if previous_mask & MEDIA_BG_IMAGE != 0 {
            tree.set_node_themed_background(id, fret_core::ThemedBackground::default());
        }
        if let Some(matrix) = color_matrix {
            mask |= MEDIA_COLOR_MATRIX;
            if tree.color_matrix(id) != matrix.as_ref() {
                tree.set_color_matrix(id, matrix).map_err(tree_error)?;
            }
        } else if previous_mask & MEDIA_COLOR_MATRIX != 0 && tree.color_matrix(id).is_some() {
            tree.set_color_matrix(id, None).map_err(tree_error)?;
        }
        if let Some(saturation) = backdrop_saturation {
            mask |= MEDIA_BACKDROP_SATURATION;
            if tree.backdrop_saturation(id) != saturation {
                tree.set_backdrop_saturation(id, saturation)
                    .map_err(tree_error)?;
            }
        } else if previous_mask & MEDIA_BACKDROP_SATURATION != 0
            && tree.backdrop_saturation(id) != 1.0
        {
            tree.set_backdrop_saturation(id, 1.0).map_err(tree_error)?;
        }
        Ok(mask)
    }
}

impl TextureResourceProjection {
    fn publish(
        self,
        tree: &mut UiTree,
        id: NodeId,
        previous_mask: u16,
    ) -> Result<u16, BundleError> {
        let mut mask = 0;
        if self.primary.is_some() {
            mask |= MEDIA_TEXTURE_RESOLUTION;
        }
        if self.fallback_texture.is_some() {
            mask |= MEDIA_FALLBACK_TEXTURE;
        }
        if self.fallback_color.is_some() {
            mask |= MEDIA_FALLBACK_COLOR;
        }
        let apply = (mask | previous_mask)
            & (MEDIA_FALLBACK_TEXTURE | MEDIA_FALLBACK_COLOR | MEDIA_TEXTURE_RESOLUTION);
        if apply != 0 {
            let mut resource = tree.texture_resource(id).copied().unwrap_or_default();
            if apply & MEDIA_FALLBACK_TEXTURE != 0 {
                resource.fallback_texture = self.fallback_texture.flatten();
            }
            if apply & MEDIA_FALLBACK_COLOR != 0 {
                resource.fallback_color = self.fallback_color.flatten();
            }
            if apply & MEDIA_TEXTURE_RESOLUTION != 0 {
                let primary = self.primary.as_ref();
                resource.resolution = primary.map(|binding| binding.resolution);
                tree.set_texture_asset_resource(
                    id,
                    primary.and_then(StoreTextureBinding::uri),
                    resource,
                )
                .map_err(tree_error)?;
            } else {
                tree.set_texture_resource(id, resource)
                    .map_err(tree_error)?;
            }
        }
        Ok(mask)
    }
}

fn straight_color([r, g, b, a]: [f32; 4]) -> Color {
    if a > 0.0 {
        Color::from_linear(r / a, g / a, b / a, a)
    } else {
        Color::TRANSPARENT
    }
}
