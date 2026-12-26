#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::rc::Rc;

use super::{
    expr::{scalar, text},
    i18n::{MAX_MESSAGE_GROUPS, MessageGroup, ParsedMessage, parse_catalog},
    *,
};
use crate::{
    blake3_128,
    emit::dag::AssetOrigin,
    model::resources::{asset_glob_matches, join_path, rgba_bytes},
    normalize_contained_path,
};

mod atlas;

pub(super) const INPUT_PROMPT_ID: u16 = u16::MAX;

pub(crate) use crate::model::resources::{
    Asset, AssetData, AssetFiles, Font, Resources, asset_kind, asset_size, font_metrics,
    mod_composite_property, mod_property_cost,
};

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
        let Some(relocated) = self.retain_assets(retained) else {
            return;
        };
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
