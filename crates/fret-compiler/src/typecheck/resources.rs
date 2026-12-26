#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod atlas;

use std::rc::Rc;

use super::{
    expr::{length_parts, scalar, text},
    i18n::{MAX_MESSAGE_GROUPS, MessageGroup, ParsedMessage, parse_catalog},
    *,
};
use crate::{blake3_128, emit::dag::AssetOrigin, normalize_contained_path};

pub(super) const INPUT_PROMPT_ID: u16 = u16::MAX;

#[derive(Debug)]
pub(crate) struct Asset {
    pub(crate) kind: u8,
    pub(crate) digest: [u8; 16],
    pub(crate) path: String,
    pub(crate) data: AssetData,
    pub(crate) decoded_bytes: u32,
}

#[derive(Debug)]
pub(crate) enum AssetData {
    Encoded(Vec<u8>),
    AtlasReference { byte_len: u32 },
}

#[derive(Debug)]
pub(crate) struct Font {
    pub(crate) family: String,
    pub(crate) assets: Vec<u32>,
    pub(crate) fallbacks: Vec<String>,
    pub(crate) metrics: [f32; 4],
}

#[derive(Default, Debug)]
pub(crate) struct Resources {
    pub(crate) assets: Vec<Asset>,
    pub(crate) fonts: Vec<Font>,
    pub(crate) locales: BTreeSet<String>,
    pub(crate) messages: Vec<MessageGroup>,
    asset_ids: BTreeMap<(usize, String, u8), u32>,
    digest_ids: BTreeMap<(u8, [u8; 16]), u32>,
    atlases: BTreeMap<String, Option<atlas::Atlas>>,
    font_ids: BTreeMap<(usize, String), u32>,
    files: BTreeMap<usize, AssetFiles>,
    canonical: BTreeMap<(usize, String), u16>,
}

impl Resources {
    pub(super) fn project(
        &mut self,
        program: &LinkedProgram,
        dags: &mut [Dag],
        tokens: &mut TokenTables,
    ) {
        // Exact manifest entries publish assets independently of source references.
        // Font families and named cursors also have runtime selection APIs.
        let mut retained: BTreeSet<_> = self
            .asset_ids
            .iter()
            .filter_map(|((package, path, kind), &id)| {
                let manifest = &program.packages.get(*package)?.manifest;
                (*package == program.root
                    || matches!(kind, 4 | 5)
                    || manifest.asset_includes.contains(path))
                .then_some(id)
            })
            .collect();
        retained.extend(
            self.fonts
                .iter()
                .flat_map(|font| font.assets.iter().copied()),
        );
        for value in asset_expressions(dags, tokens) {
            retained.extend(value.preorder().filter_map(asset_constant));
        }
        if retained.len() == self.assets.len() {
            return;
        }
        let relocated: BTreeMap<_, _> = retained.into_iter().zip(0u32..).collect();
        let mut ids = 0u32..;
        self.assets
            .retain(|_| ids.next().is_some_and(|id| relocated.contains_key(&id)));
        self.asset_ids
            .retain(|_, id| relocate_asset(id, &relocated));
        for font in &mut self.fonts {
            font.assets.retain_mut(|id| relocate_asset(id, &relocated));
        }
        for value in asset_expressions_mut(dags, tokens) {
            value.visit_mut(&mut |expr| {
                if let Some(id) = asset_constant(expr)
                    && let Some(&new) = relocated.get(&id)
                {
                    *expr = constant(expr.ty, u64::from(new));
                }
            });
        }
    }

    pub(crate) fn atlas_bytes(&self) -> Option<(u32, u32)> {
        self.assets
            .iter()
            .try_fold((0u32, 0u32), |(font, texture), asset| {
                if asset.kind == 4 {
                    Some((font.checked_add(asset.decoded_bytes)?, texture))
                } else {
                    Some((font, texture.checked_add(asset.decoded_bytes)?))
                }
            })
    }

    pub(crate) fn asset_paths(
        &self,
        program: &LinkedProgram,
    ) -> BTreeMap<String, BTreeSet<String>> {
        let mut paths = BTreeMap::<_, BTreeSet<_>>::new();
        for (package, path, _) in self.asset_ids.keys() {
            if let Some(package) = program.packages.get(*package) {
                paths
                    .entry(package.root.clone())
                    .or_default()
                    .insert(path.clone());
            }
        }
        paths
    }

    pub(crate) fn font_id(&self, package: usize, family: &str) -> Option<u32> {
        self.font_ids.get(&(package, family.to_owned())).copied()
    }
}

pub(super) fn asset_expressions<'a>(
    dags: &'a [Dag],
    tokens: &'a TokenTables,
) -> impl Iterator<Item = &'a Expr> {
    dags.iter()
        .map(|dag| &dag.root)
        .chain(
            tokens
                .definitions
                .values()
                .filter(|schema| schema.id.is_some())
                .flat_map(|schema| {
                    schema
                        .fields
                        .values()
                        .filter_map(|slot| slot.value.as_ref())
                }),
        )
        .chain(tokens.themes.iter().flat_map(|theme| theme.values.values()))
}

pub(super) fn asset_expressions_mut<'a>(
    dags: &'a mut [Dag],
    tokens: &'a mut TokenTables,
) -> impl Iterator<Item = &'a mut Expr> {
    dags.iter_mut()
        .map(|dag| &mut dag.root)
        .chain(
            tokens
                .definitions
                .values_mut()
                .filter(|schema| schema.id.is_some())
                .flat_map(|schema| {
                    schema
                        .fields
                        .values_mut()
                        .filter_map(|slot| slot.value.as_mut())
                }),
        )
        .chain(
            tokens
                .themes
                .iter_mut()
                .flat_map(|theme| theme.values.values_mut()),
        )
}

fn asset_constant(expr: &Expr) -> Option<u32> {
    if !matches!(
        types::base(expr.ty),
        TY_ASSET_ICON_ID
            | TY_ASSET_IMAGE_ID
            | TY_ASSET_CUE_ID
            | TY_ASSET_FONT_ID
            | TY_ASSET_CURSOR_ID
    ) {
        return None;
    }
    u32::try_from(scalar(expr)?).ok()
}

fn relocate_asset(id: &mut u32, relocated: &BTreeMap<u32, u32>) -> bool {
    if let Some(&new) = relocated.get(id) {
        *id = new;
        true
    } else {
        false
    }
}

impl Checker<'_> {
    pub(super) fn load_resources(&mut self) {
        let mut packages = BTreeMap::new();
        for &module in &self.active_modules {
            if let Some(m) = self.program.modules.get(module) {
                packages.entry(m.package).or_insert(module);
            }
        }
        // Reserve null locale independently of the actual BCP-47 interner.
        self.checked.resources.locales.insert(String::new());
        for (package, module) in packages {
            let Some(p) = self.program.packages.get(package) else {
                continue;
            };
            let manifest = &p.manifest;
            let root = p.root.as_str();
            let site = Site {
                module,
                owner: 0,
                reach: None,
                scope: Scope::Const,
                pseudo: false,
                scroll: false,
            };
            let Some(m) = self.program.modules.get(module) else {
                continue;
            };
            let node = m.ast.syntax();
            if !manifest.asset_includes.is_empty() {
                let files = AssetFiles::collect(self.fs, root, &manifest.asset_includes);
                for file in &files.included {
                    if let Some(kind) = asset_kind(file) {
                        self.insert_asset(site, node, package, file, kind);
                    }
                }
                self.checked.resources.files.insert(package, files);
            }
            for cursor in manifest.cursors.values() {
                self.insert_asset(site, node, package, &cursor.file, 5);
            }
            for (family, font) in &manifest.font_families {
                let mut ids = Vec::new();
                let mut metrics = None;
                for file in &font.files {
                    if let Some(id) = self.insert_asset(site, node, package, file, 4) {
                        if metrics.is_none() {
                            metrics =
                                self.checked
                                    .resources
                                    .assets
                                    .get(id as usize)
                                    .and_then(|asset| match &asset.data {
                                        AssetData::Encoded(bytes) => font_metrics(bytes),
                                        AssetData::AtlasReference { .. } => None,
                                    });
                        }
                        ids.push(id);
                    }
                }
                if let Some(metrics) = metrics
                    && let Ok(id) = u32::try_from(self.checked.resources.fonts.len())
                {
                    self.checked
                        .resources
                        .font_ids
                        .insert((package, family.clone()), id);
                    self.checked.resources.fonts.push(Font {
                        family: family.clone(),
                        assets: ids,
                        fallbacks: font.fallback.clone(),
                        metrics,
                    });
                } else {
                    self.error(
                        site,
                        node,
                        "E606",
                        format!("font family `{family}` requires valid primary font metrics"),
                    );
                }
            }
            for locale in manifest.font_lang_overrides.keys() {
                self.locale(site, node, locale);
            }
            if let Some(i18n) = &manifest.i18n {
                self.load_i18n(site, node, package, root, i18n);
            }
        }
    }

    fn load_i18n(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        package: usize,
        root: &str,
        spec: &crate::I18nSpec,
    ) -> Option<()> {
        let (dir, file) = spec
            .canonical
            .rsplit_once('/')
            .unwrap_or(("", &spec.canonical));
        let locale = file.strip_suffix(".ftl").unwrap_or(file);
        self.locale(site, node, locale)?;
        let canonical = self.read_catalog(site, node, root, &spec.canonical)?;
        if self
            .checked
            .resources
            .messages
            .len()
            .checked_add(canonical.len())
            .is_none_or(|n| n > MAX_MESSAGE_GROUPS)
        {
            self.error(site, node, "W603", "too many messages for the ABI catalog");
            return None;
        }
        let mut ids = BTreeMap::new();
        for (key, message) in canonical {
            let id = u16::try_from(self.checked.resources.messages.len()).ok()?;
            if let Some(usage) = self.usage.get_mut(package) {
                usage.declared_i18n_keys.insert(key.clone());
            }
            self.checked
                .resources
                .canonical
                .insert((package, key.clone()), id);
            ids.insert(key.clone(), id);
            self.checked.resources.messages.push(MessageGroup::new(
                package,
                key,
                locale.to_owned(),
                message,
            ));
        }
        for translation in spec
            .locales
            .iter()
            .filter(|name| name.as_str() != locale)
            .collect::<BTreeSet<_>>()
        {
            if self.locale(site, node, translation).is_none() {
                continue;
            }
            let file = join_path(dir, &format!("{translation}.ftl"));
            let Some(messages) = self.read_catalog(site, node, root, &file) else {
                continue;
            };
            if !messages.keys().eq(ids.keys()) {
                self.diagnostics.push(CompilerDiagnostic::error(
                    "E607",
                    join_path(root, &file),
                    None,
                    format!("locale `{translation}` does not contain the canonical message keys"),
                ));
            }
            for (key, message) in messages {
                let Some(group) = ids
                    .get(&key)
                    .and_then(|id| self.checked.resources.messages.get_mut(usize::from(*id)))
                else {
                    continue;
                };
                if !group.canonical.same_signature(&message) {
                    self.diagnostics.push(CompilerDiagnostic::error(
                        "E607",
                        join_path(root, &file),
                        Some(message.span),
                        format!(
                            "inconsistent signature for message `{key}` in locale `{translation}`"
                        ),
                    ));
                } else {
                    group.translations.insert(translation.clone(), message);
                }
            }
        }
        Some(())
    }

    fn read_catalog(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        root: &str,
        file: &str,
    ) -> Option<BTreeMap<String, ParsedMessage>> {
        let Ok(file) = normalize_contained_path(self.fs, root, "", file) else {
            self.error(site, node, "E604", "locale path escapes the package");
            return None;
        };
        let path = join_path(root, &file);
        let Some(content) = self.fs.source_text(&path) else {
            self.error(
                site,
                node,
                "E606",
                format!("missing locale catalog `{file}`"),
            );
            return None;
        };
        parse_catalog(&path, &content)
            .map_err(|errors| self.diagnostics.extend(errors))
            .ok()
    }

    pub(super) fn locale(&mut self, site: Site, node: &SyntaxNode, locale: &str) -> Option<()> {
        let mut parts = locale.split('-');
        if !parts.next().is_some_and(|first| {
            (2..=8).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_alphabetic())
        }) || !parts.all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
        }) {
            self.error(
                site,
                node,
                "E607",
                format!("invalid BCP-47 locale `{locale}`"),
            );
            return None;
        }
        self.checked.resources.locales.insert(locale.to_owned());
        Some(())
    }

    pub(super) fn font(&mut self, site: Site, node: &SyntaxNode, name: &str) -> Option<u32> {
        let package = self.program.modules.get(site.module)?.package;
        if let Some(usage) = self.usage.get_mut(package) {
            usage.used_font_families.insert(name.to_owned());
        }
        let id = self.checked.resources.font_id(package, name);
        if id.is_none() {
            self.error(
                site,
                node,
                "E605",
                format!("font family `{name}` must be declared in [fonts.families]"),
            );
        }
        id
    }

    pub(super) fn asset(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        raw: &str,
        ty: Ty,
    ) -> Option<Expr> {
        let package = self.program.modules.get(site.module)?.package;
        let p = self.program.packages.get(package)?;
        let normalized = match normalize_contained_path(self.fs, &p.root, "", raw) {
            Ok(path) => path,
            Err(err) => {
                self.error(site, node, "E604", err.message);
                return None;
            }
        };
        let includes = &p.manifest.asset_includes;
        let file = self
            .checked
            .resources
            .files
            .get(&package)
            .and_then(|files| files.resolve(includes, &normalized))
            .unwrap_or(normalized);
        let kind = match ty {
            TY_ASSET_ICON_ID => 1,
            TY_ASSET_IMAGE_ID => 2,
            TY_ASSET_CUE_ID => 3,
            TY_ASSET_FONT_ID => 4,
            TY_ASSET_CURSOR_ID => 5,
            _ => return None,
        };
        let id = self.insert_asset(site, node, package, &file, kind)?;
        if let Some(usage) = self.usage.get_mut(package) {
            usage.used_asset_globs.extend(
                includes
                    .iter()
                    .filter(|glob| asset_glob_matches(glob, &file))
                    .cloned(),
            );
        }
        // Byte-identical assets share a runtime ID. Keep the resolved source on
        // the value so aliases and constant inlining retain the authored target.
        Some(Expr {
            ty,
            kind: ExprKind::Constant(Constant::Asset {
                id,
                origin: Rc::new(AssetOrigin {
                    package,
                    kind,
                    path: file,
                }),
            }),
        })
    }

    fn insert_asset(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        package: usize,
        path: &str,
        kind: u8,
    ) -> Option<u32> {
        let key = (package, path.to_owned(), kind);
        if let Some(id) = self.checked.resources.asset_ids.get(&key) {
            return Some(*id);
        }
        let p = self.program.packages.get(package)?;
        let atlas = atlas::sub_uri(path);
        if path.contains('\0')
            || normalize_contained_path(self.fs, &p.root, "", path).is_err()
            || atlas.is_some_and(|(descriptor, _)| {
                normalize_contained_path(self.fs, &p.root, "", descriptor).is_err()
            })
        {
            self.error(
                site,
                node,
                "E604",
                format!("asset `{path}` escapes the package"),
            );
            return None;
        }
        let full_path = join_path(&p.root, path);
        let asset = match atlas {
            Some((descriptor, sprite)) if kind == 2 => {
                self.atlas_asset(p, path, &full_path, descriptor, sprite)
            }
            Some(_) => Err("atlas sprite must be used as an image asset"),
            None => self.encoded_asset(path, &full_path, kind),
        };
        let asset = match asset {
            Ok(asset) => asset,
            Err(reason) => {
                self.error(site, node, "E606", format!("{reason} `{path}`"));
                return None;
            }
        };
        let resources = &mut self.checked.resources;
        let digest = asset.digest;
        let id = if let Some(id) = resources.digest_ids.get(&(kind, digest)) {
            *id
        } else {
            let id = u32::try_from(resources.assets.len()).ok()?;
            resources.assets.push(asset);
            resources.digest_ids.insert((kind, digest), id);
            id
        };
        resources.asset_ids.insert(key, id);
        Some(id)
    }

    fn encoded_asset(&self, path: &str, full_path: &str, kind: u8) -> Result<Asset, &'static str> {
        let bytes = self.fs.read_bytes(full_path).ok_or("missing asset")?;
        self.validate_encoded_asset(path, kind, bytes)
    }

    fn validate_encoded_asset(
        &self,
        path: &str,
        kind: u8,
        bytes: Vec<u8>,
    ) -> Result<Asset, &'static str> {
        let decoded_bytes = asset_size(path, kind, &bytes, self.profile.max_texture_dimension)
            .ok_or("invalid or oversized asset")?;
        Ok(Asset {
            kind,
            digest: blake3_128(&bytes),
            path: path.to_owned(),
            data: AssetData::Encoded(bytes),
            decoded_bytes,
        })
    }

    fn atlas_asset(
        &mut self,
        package: &crate::linker::LinkedPackage,
        path: &str,
        full_path: &str,
        descriptor: &str,
        sprite: &str,
    ) -> Result<Asset, &'static str> {
        let host_extent = self.fs.asset_image_extent(full_path);
        if host_extent.is_none()
            && let Some(bytes) = self.fs.read_bytes(full_path)
        {
            let asset = self.validate_encoded_asset(path, 2, bytes)?;
            if asset.decoded_bytes == 0 {
                return Err("atlas sprite requires a raster image");
            }
            return Ok(asset);
        }

        let descriptor = self
            .checked
            .resources
            .atlases
            .entry(join_path(&package.root, descriptor))
            .or_insert_with_key(|path| self.fs.read_bytes(path).and_then(atlas::Atlas::new));
        let extent = match host_extent {
            Some(extent) => extent,
            None => descriptor
                .as_mut()
                .ok_or("missing or invalid atlas for sprite")?
                .sprite(sprite)?,
        };
        let decoded_bytes = rgba_bytes(extent, self.profile.max_texture_dimension)
            .ok_or("invalid or oversized atlas sprite")?;
        let reference = atlas::reference(
            &package.manifest,
            path,
            extent,
            descriptor.as_ref().map(|atlas| atlas.digest),
        );
        let byte_len =
            u32::try_from(reference.len()).map_err(|_| "atlas sprite reference is too long")?;
        Ok(Asset {
            kind: 2,
            digest: blake3_128(&reference),
            path: path.to_owned(),
            data: AssetData::AtlasReference { byte_len },
            decoded_bytes,
        })
    }

    pub(super) fn localization(
        &mut self,
        site: Site,
        env: &Env,
        node: &SyntaxNode,
        args: &[ast::Arg],
    ) -> Option<Expr> {
        if !site.host_allowed() {
            self.error(
                site,
                node,
                self.static_error(site),
                "localization requires a live host catalog",
            );
            return None;
        }
        let package = self.program.modules.get(site.module)?.package;
        let key_expr = args
            .first()
            .and_then(ast::Arg::value)
            .and_then(|e| self.expr(site, env, e, None))?;
        if !self.public(
            site,
            node,
            &key_expr,
            "a localization key. Give `t(...)` a public string literal key.",
            true,
        ) {
            return None;
        }
        let Some(key) = text(&key_expr) else {
            self.error(
                site,
                node,
                "E607",
                "localization key must be a constant string",
            );
            return None;
        };
        let Some(&id) = self
            .checked
            .resources
            .canonical
            .get(&(package, key.to_owned()))
        else {
            self.error(
                site,
                node,
                "E607",
                format!("localization key `{key}` is missing from the canonical catalog"),
            );
            return None;
        };
        if let Some(report) = self.usage.get_mut(package) {
            report.used_i18n_keys.insert(key.to_owned());
        }
        let (mut arguments, mut inline_values) = (None, None);
        let mut names = BTreeSet::new();
        let mut inline = BTreeSet::new();
        for arg in args.iter().skip(1) {
            let arg_key = arg.key().map(|n| super::key(&n));
            let e = arg.value()?;
            let value = self.expr(site, env, e, None)?;
            if !self.public(
                site,
                arg.syntax(),
                &value,
                "localization arguments and inline slots. A `.ftl` translation can choose what to display based on its inputs. \
                 Pass only public values to `t(...)` and display the secret separately in bounded text, \
                 for example `text(value, w: 120dp, truncate: true)`.",
                true,
            ) {
                return None;
            }
            let nominal = self.checked.types.get(value.ty);
            if let Some(nominal) = nominal.filter(|n| n.kind == NominalTypeKind::Struct) {
                if arg_key.as_deref() == Some("inline") {
                    inline.extend(nominal.members.iter().map(|(name, _)| name.clone()));
                    if nominal
                        .members
                        .iter()
                        .any(|(_, ty)| !matches!(*ty, TY_RICH_SPAN_ID | TY_RICH_TEXT_ID))
                    {
                        self.error(site, arg.syntax(), "E607", "inline localization fields must be non-null RichSpan or RichText values");
                    }
                    if inline_values.replace(value).is_some() {
                        self.error(
                            site,
                            arg.syntax(),
                            "E607",
                            "duplicate localization inline argument",
                        );
                    }
                } else if arg_key.as_deref() == Some("args") {
                    names.extend(nominal.members.iter().map(|(name, _)| name.clone()));
                    if nominal.members.iter().any(|(_, ty)| {
                        !matches!(
                            *ty,
                            TY_STRING_ID
                                | TY_INT_ID
                                | TY_U64_ID
                                | TY_NUMBER_ID
                                | TY_RATIO_ID
                                | TY_BOOL_ID
                        )
                    }) {
                        self.error(
                            site,
                            arg.syntax(),
                            "E607",
                            "localization arguments must be non-null public scalars",
                        );
                    }
                    if arguments.replace(value).is_some() {
                        self.error(
                            site,
                            arg.syntax(),
                            "E607",
                            "duplicate localization args argument",
                        );
                    }
                } else {
                    self.error(site, arg.syntax(), "E607", "unknown localization argument");
                }
            } else {
                self.error(
                    site,
                    arg.syntax(),
                    "E607",
                    "localization args and inline slots require records",
                );
            }
        }
        let message = self.checked.resources.messages.get_mut(usize::from(id))?;
        if !message.bind_arguments(&names, &inline) {
            self.error(
                site,
                node,
                "E607",
                format!("localization arguments for `{key}` do not match the catalog signature"),
            );
        }
        let ty = if inline.is_empty() {
            TY_STRING_ID
        } else {
            TY_RICH_TEXT_ID
        };
        if inline_values.is_some() && arguments.is_none() {
            arguments = Some(self.composite(site, node, NominalTypeKind::Tuple, Vec::new())?);
        }
        let args = arguments.into_iter().chain(inline_values).collect();
        Some(Expr {
            ty,
            kind: ExprKind::Apply {
                opcode: OP_LOAD_I18N,
                mode: id,
                args,
            },
        })
    }
}

pub(crate) fn mod_composite_property(name: &str) -> bool {
    matches!(
        name,
        "backdrop_blur"
            | "filter_blur"
            | "drop_shadow"
            | "box_shadow"
            | "isolation"
            | "blend_mode"
            | "mask"
    )
}

pub(crate) fn mod_property_cost(
    types: &Types,
    profile: &MountProfile,
    name: &str,
    value: &Expr,
) -> Option<(u16, f32)> {
    let numeric = scalar(value);
    let length = literal_length(value);
    let number = numeric
        .filter(|_| matches!(value.ty, TY_NUMBER_ID | TY_RATIO_SCALE_ID | TY_ANGLE_ID))
        .map(f64::from_bits);
    let bound = |value: &Expr, min: f32, max: f32| {
        literal_length(value).is_some_and(|(tag, val)| {
            !matches!(tag, LEN_TAG_DP | LEN_TAG_PX) || !(min..=max).contains(&val)
        })
    };
    let member = |name: &str| {
        let ExprKind::Composite { slots } = &value.kind else {
            return None;
        };
        let (id, _) = types.field(value.ty, name)?;
        slots
            .iter()
            .find(|(slot, _)| *slot == id)
            .map(|(_, expr)| expr)
    };
    let field_bound = |name, min, max| member(name).is_some_and(|v| bound(v, min, max));
    let invalid = match name {
        "font_size" => length.is_some_and(|(tag, v)| match tag {
            LEN_TAG_DP | LEN_TAG_PX => !(8.0..=64.0).contains(&v),
            LEN_TAG_REM => !(0.5..=4.0).contains(&v),
            _ => true,
        }),
        "line_height" => number.is_some_and(|n| !(0.8..=3.0).contains(&n)),
        "letter_spacing" => length.is_some_and(|(tag, v)| match tag {
            LEN_TAG_DP | LEN_TAG_PX => v.abs() > 8.0,
            LEN_TAG_REM => !(-0.1..=0.5).contains(&v),
            _ => true,
        }),
        "scale" | "scale_x" | "scale_y" => number.is_some_and(|n| !(0.5..=1.5).contains(&n)),
        "rotate" => number.is_some_and(|r| r.to_degrees().abs() > 15.0),
        "backdrop_blur" | "filter_blur" => {
            bound(value, 0.0, profile.max_mod_blur_radius_dp.min(64.0))
        }
        "drop_shadow" => {
            field_bound("blur", 0.0, profile.max_mod_blur_radius_dp.min(64.0))
                || ["x", "y"]
                    .into_iter()
                    .any(|key| field_bound(key, -32.0, 32.0))
        }
        "cursor" => numeric == Some(crate::blake3_64(b"none")),
        "outline" => field_bound("width", 0.0, 8.0) || field_bound("offset", -8.0, 8.0),
        "box_shadow" => {
            value.ty != TY_NULL_LITERAL && member("blur").is_none()
                || field_bound("blur", 0.0, 64.0)
                || ["offset_x", "offset_y", "spread"]
                    .into_iter()
                    .any(|key| field_bound(key, -32.0, 32.0))
        }
        "text_outline" => field_bound("width", 0.0, 4.0),
        "text_shadow" => {
            field_bound("blur", 0.0, 4.0)
                || ["x", "y", "offset_x", "offset_y"]
                    .into_iter()
                    .any(|key| field_bound(key, -8.0, 8.0))
        }
        "transform" => ["x", "y"]
            .into_iter()
            .any(|key| field_bound(key, -16.0, 16.0)),
        "x" | "y" => bound(value, -16.0, 16.0),
        _ => false,
    };
    if invalid {
        return None;
    }
    let max_blur = |field: Option<&Expr>, limit: f32| {
        field
            .and_then(literal_length)
            .map_or(limit, |(_, radius)| radius)
    };
    let (mut offscreen, mut radius) = (false, 0.0);
    match name {
        "backdrop_blur" | "filter_blur" => {
            radius = max_blur(Some(value), profile.max_mod_blur_radius_dp.min(64.0));
            offscreen = radius > 0.0;
        }
        "box_shadow" if value.ty != TY_NULL_LITERAL => {
            radius = member("blur").map_or(0.0, |v| max_blur(Some(v), 64.0));
            offscreen = radius > 0.0;
        }
        "isolation" => offscreen = numeric.is_none_or(|tag| tag != blake3_64(b"auto")),
        "blend_mode" => offscreen = numeric.is_none_or(|tag| tag != blake3_64(b"src_over")),
        "mask" => offscreen = numeric.is_none_or(|tag| tag != blake3_64(b"none")),
        "drop_shadow" if value.ty != TY_NULL_LITERAL => {
            radius = max_blur(member("blur"), profile.max_mod_blur_radius_dp.min(64.0));
            offscreen = true;
        }
        _ => {}
    }
    Some((u16::from(offscreen), radius))
}

fn literal_length(value: &Expr) -> Option<(u32, f32)> {
    (value.ty == TY_LENGTH_ID)
        .then(|| scalar(value))
        .flatten()
        .map(|bits| {
            let (tag, raw) = length_parts(bits);
            (tag, f32::from_bits(raw))
        })
}

fn join_path(base: &str, path: &str) -> String {
    if base.is_empty() {
        path.to_owned()
    } else {
        format!("{}/{path}", base.trim_end_matches('/'))
    }
}

#[derive(Debug, Default)]
pub(crate) struct AssetFiles {
    pub(crate) included: BTreeSet<String>,
    descriptors: BTreeSet<String>,
}

impl AssetFiles {
    pub(crate) fn collect(fs: &dyn PackageFs, root: &str, patterns: &[String]) -> Self {
        let mut files = Self::default();
        let mut dirs = vec![(String::new(), 0)];
        while let Some((dir, depth)) = dirs.pop() {
            if depth > 64 {
                continue;
            }
            if let Some(entries) = fs.list_dir(&join_path(root, &dir)) {
                for entry in entries
                    .into_iter()
                    .filter(|n| !n.contains(['/', '\\']) && !n.starts_with('.'))
                {
                    let path = join_path(&dir, &entry);
                    let full = join_path(root, &path);
                    if fs.is_symlink_escape(&full) {
                        continue;
                    }
                    if fs.list_dir(&full).is_some() {
                        dirs.push((path, depth + 1));
                    } else if path.ends_with(".atlas.json") {
                        files.descriptors.insert(path);
                    } else if patterns.iter().any(|glob| glob_matches(glob, &path)) {
                        files.included.insert(path);
                    }
                }
            }
        }
        files
    }

    fn resolve(&self, includes: &[String], path: &str) -> Option<String> {
        let atlas = atlas::sub_uri(path);
        if let Some(file) = self.included.get(path).or_else(|| {
            self.included.iter().find(|file| {
                let name = file.strip_prefix("assets/").unwrap_or(file);
                name == path
                    || name.rsplit_once('.').is_some_and(|(stem, ext)| {
                        stem == path
                            && !ext.contains('/')
                            && (atlas.is_none() || image_extension(ext))
                    })
            })
        }) {
            return Some(file.clone());
        }

        // A native descriptor indexes complete sprite keys, including any dots in the key.
        let (descriptor, sprite) = atlas?;
        let under_assets = join_path("assets", descriptor);
        [descriptor, &under_assets]
            .into_iter()
            .find_map(|descriptor| {
                let file = join_path(descriptor, sprite);
                (self.descriptors.contains(descriptor)
                    && includes.iter().any(|glob| asset_glob_matches(glob, &file)))
                .then_some(file)
            })
    }
}

fn asset_glob_matches(glob: &str, path: &str) -> bool {
    glob_matches(glob, path)
        || atlas::sub_uri(path).is_some_and(|(descriptor, _)| glob_matches(glob, descriptor))
}

fn glob_matches(glob: &str, path: &str) -> bool {
    let pattern: Vec<_> = glob.split('/').collect();
    let segments: Vec<_> = path.split('/').collect();
    let mut matched = vec![false; segments.len() + 1];
    if let Some(first) = matched.first_mut() {
        *first = true;
    }
    for part in pattern {
        if part == "**" {
            let mut found = false;
            for m in &mut matched {
                found |= *m;
                *m = found;
            }
        } else {
            let old = matched.clone();
            for (slot, (matched, segment)) in
                matched.iter_mut().skip(1).zip(old.iter().zip(&segments))
            {
                *slot = *matched && segment_glob(part.as_bytes(), segment.as_bytes());
            }
            if let Some(first) = matched.first_mut() {
                *first = false;
            }
        }
    }
    matched.last() == Some(&true)
}

fn segment_glob(mut pattern: &[u8], mut candidate: &[u8]) -> bool {
    let mut star = None;
    while let Some((&ch, tail)) = candidate.split_first() {
        match pattern.split_first() {
            Some((b'*', rest)) => {
                pattern = rest;
                star = Some((rest, candidate));
            }
            Some((&p, rest)) if p == ch || p == b'?' => {
                pattern = rest;
                candidate = tail;
            }
            _ => {
                if let Some((restart, input)) = star
                    && let Some((_, next)) = input.split_first()
                {
                    star = Some((restart, next));
                    pattern = restart;
                    candidate = next;
                } else {
                    return false;
                }
            }
        }
    }
    pattern.iter().all(|&byte| byte == b'*')
}

pub(crate) fn asset_kind(path: &str) -> Option<u8> {
    if atlas::sub_uri(path).is_some() {
        return Some(2);
    }
    let ext = path.rsplit_once('.')?.1;
    Some(match ext {
        "svg" => 1,
        ext if image_extension(ext) => 2,
        "wav" | "ogg" | "opus" => 3,
        "ttf" | "otf" => 4,
        "cur" => 5,
        _ => return None,
    })
}

fn image_extension(ext: &str) -> bool {
    matches!(ext, "png" | "ktx2" | "webp" | "jpg" | "jpeg")
}

pub(crate) fn asset_size(path: &str, kind: u8, bytes: &[u8], max_dimension: u32) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let ext = path.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    if kind == 4 {
        font_metrics(bytes)?;
        return u32::try_from(bytes.len()).ok();
    }
    if kind == 3 {
        if (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(&b"WAVE"[..]))
            || bytes.starts_with(b"OggS")
        {
            return Some(0);
        }
        return None;
    }
    let extent = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR") {
        (big_u32(bytes, 16)?, big_u32(bytes, 20)?)
    } else if bytes.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        (SafeBytes(bytes).u32_le(20)?, SafeBytes(bytes).u32_le(24)?)
    } else if ext == "svg" && std::str::from_utf8(bytes).ok()?.contains("<svg") {
        // Vector resources have no predecoded texture. Rasterization is host-owned.
        return Some(0);
    } else if ext == "cur" {
        cur_extent(SafeBytes(bytes))?
    } else if matches!(ext, "webp" | "jpg" | "jpeg") || atlas::sub_uri(path).is_some() {
        image_extent(bytes)?
    } else {
        return None;
    };
    rgba_bytes(extent, max_dimension)
}

fn rgba_bytes((w, h): (u32, u32), max_dimension: u32) -> Option<u32> {
    if w == 0 || h == 0 || w > max_dimension || h > max_dimension {
        return None;
    }
    w.checked_mul(h)?.checked_mul(4)
}

fn image_extent(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        let r = SafeBytes(bytes);
        return match r.slice(12, 4)? {
            b"VP8X" => Some(((r.u32_le(24)? & 0xff_ffff) + 1, (r.u32_le(26)? >> 8) + 1)),
            b"VP8 " => {
                if (r.u8_at(20)? & 1) != 0 || r.slice(23, 3)? != [0x9d, 0x01, 0x2a] {
                    return None;
                }
                Some((
                    u32::from(r.u16_le(26)? & 0x3fff),
                    u32::from(r.u16_le(28)? & 0x3fff),
                ))
            }
            b"VP8L" => {
                if r.u8_at(20)? != 0x2f {
                    return None;
                }
                let bits = r.u32_le(21)?;
                Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            _ => None,
        };
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut offset = 2usize;
    while let Some(marker) = bytes.get(offset..offset.checked_add(2)?) {
        let [0xff, kind] = marker else {
            return None;
        };
        let length = usize::from(big_u16(bytes, offset + 2)?);
        if matches!(*kind, 0xc0..=0xc3) {
            return Some((
                u32::from(big_u16(bytes, offset + 7)?),
                u32::from(big_u16(bytes, offset + 5)?),
            ));
        }
        if length < 2 || *kind == 0xda {
            return None;
        }
        offset = offset.checked_add(length + 2)?;
    }
    None
}

fn cur_extent(raw: SafeBytes<'_>) -> Option<(u32, u32)> {
    if raw.slice(0, 4)? != [0x00, 0x00, 0x02, 0x00] {
        return None;
    }
    let count = usize::from(raw.u16_le(4)?);
    if count == 0 {
        return None;
    }
    let mut max_w = 0u32;
    let mut max_h = 0u32;
    for i in 0..count {
        let entry = 6usize.checked_add(i.checked_mul(16)?)?;
        let w = match raw.u8_at(entry)? {
            0 => 256,
            n => u32::from(n),
        };
        let h = match raw.u8_at(entry + 1)? {
            0 => 256,
            n => u32::from(n),
        };
        let size = usize::try_from(raw.u32_le(entry + 8)?).ok()?;
        let offset = usize::try_from(raw.u32_le(entry + 12)?).ok()?;
        raw.slice(offset, size)?;
        max_w = max_w.max(w);
        max_h = max_h.max(h);
    }
    Some((max_w, max_h))
}

fn big_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn big_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

pub(crate) fn font_metrics(bytes: &[u8]) -> Option<[f32; 4]> {
    if !matches!(bytes.get(..4)?, b"\0\x01\0\0" | b"OTTO" | b"true") {
        return None;
    }
    let count = usize::from(big_u16(bytes, 4)?);
    let table = |tag: &[u8; 4]| {
        for i in 0..count {
            let off = 12 + i * 16;
            if bytes.get(off..off + 4)? == tag {
                return SafeBytes(bytes).slice(
                    big_u32(bytes, off + 8)? as usize,
                    big_u32(bytes, off + 12)? as usize,
                );
            }
        }
        None
    };
    let units = f32::from(big_u16(table(b"head")?, 18)?);
    if !((16.0..=16384.0).contains(&units)) {
        return None;
    }
    let hhea = table(b"hhea")?;
    Some([
        f32::from(big_u16(hhea, 4)? as i16) / units,
        -f32::from(big_u16(hhea, 6)? as i16) / units,
        f32::from(big_u16(hhea, 8)? as i16) / units,
        units,
    ])
}
