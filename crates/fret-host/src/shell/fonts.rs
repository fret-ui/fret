use fret_core::text::TextLayoutCache;

/// Selects the initial font supply for a native host.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FontPolicy {
    /// Prefer system faces when enabled, with bundled faces available as a fallback.
    #[default]
    SystemFallback,
    /// Skip system discovery and start with bundled faces when enabled.
    BundledOnly,
}

pub(crate) fn text_cache(policy: FontPolicy) -> TextLayoutCache {
    #[cfg(feature = "system-fonts")]
    if policy == FontPolicy::SystemFallback {
        return system::text_cache();
    }
    #[cfg(not(feature = "system-fonts"))]
    let _ = policy;

    #[cfg(feature = "bundled-fonts")]
    {
        TextLayoutCache::with_bundled_fonts()
    }
    #[cfg(not(feature = "bundled-fonts"))]
    {
        TextLayoutCache::new()
    }
}

#[cfg(feature = "system-fonts")]
pub(super) mod system {
    use std::collections::HashMap;

    use fontique::{Collection, FallbackKey, FamilyId, Script, SourceKind};
    use fonttide::{
        Catalog, CjkFallbackPreset, CjkScript, ClusterQuery, ContentDigest, DisplayDensity,
        FontLimits, FontQuery, FontRegistry, GenericFamily as NativeGeneric, LocatedFace,
        NoopCheckpoint, PlatformCatalog, ResidentEvictionPolicy, ResolvedFace,
    };
    use fret_core::text::{Blob, CjkLocale, GenericFamily, TextLayoutCache};

    const HAN: Script = Script::from_bytes(*b"Hani");

    pub(super) fn text_cache() -> TextLayoutCache {
        // Preserve installed family names and the platform's broader script fallbacks.
        let mut text = TextLayoutCache::with_system_fonts();
        #[cfg(feature = "bundled-fonts")]
        text.register_font_blob(Blob::new(std::sync::Arc::new(ttf_noto_sans::REGULAR)));
        if let Ok(registry) = platform_registry() {
            install_platform_faces(&mut text, &registry);
        }
        text
    }

    fn platform_registry() -> Result<FontRegistry, fonttide::Error> {
        registry_for_density(DisplayDensity::Standard)
    }

    fn registry_for_density(density: DisplayDensity) -> Result<FontRegistry, fonttide::Error> {
        let platform = PlatformCatalog::open(&NoopCheckpoint)?.with_display_density(density);
        // Large installed collections can serve through Fontique's existing path-backed sources.
        let limits = FontLimits {
            max_bytes: 32 * 1024 * 1024,
            ..FontLimits::default()
        };
        let catalog = Catalog::builder()
            .with_limits(limits)
            .with_platform(platform)
            .build(&NoopCheckpoint)?;
        Ok(FontRegistry::new(catalog)
            .with_resident_eviction_policy(ResidentEvictionPolicy::EvictLru))
    }

    fn generic_query(generic: NativeGeneric, language: Option<&str>) -> FontQuery {
        let mut query = FontQuery::new([generic]);
        query.language = language.map(str::to_owned);
        query
    }

    fn install_platform_faces(text: &mut TextLayoutCache, registry: &FontRegistry) {
        let fonts = text.font_collection_mut();
        // Every window shares these generic families regardless of its locale.
        let mut sources = Sources::new();
        let mut primary = |generic| {
            let query = generic_query(generic, None);
            lazy_family(fonts, registry, &query, None).or_else(|| {
                let resolved = registry.resolve(&query, &NoopCheckpoint).ok().flatten()?;
                family_for_face(fonts, &mut sources, &resolved.face)
            })
        };
        let ui = primary(NativeGeneric::SystemUi);
        let sans = primary(NativeGeneric::SansSerif);
        if let Some(id) = ui.or(sans) {
            prefer_generic(fonts, GenericFamily::SystemUi, id);
            prefer_generic(fonts, GenericFamily::UiSansSerif, id);
        }
        if let Some(id) = sans.or(ui) {
            prefer_generic(fonts, GenericFamily::SansSerif, id);
        }
        let han = FallbackKey::from(HAN);
        let neutral = fonts.fallback_families(han).next();
        let emoji = fonts.generic_families(GenericFamily::Emoji).next();
        let mut neutral_fallback = |id: Option<FamilyId>, sample| {
            let query = id
                .and_then(|id| fonts.family_name(id))
                .map(|name| FontQuery::new([name]));
            fallback_family(fonts, registry, &mut sources, query.as_ref(), sample)
        };
        let han_id = neutral_fallback(neutral, "一");
        let emoji_id = neutral_fallback(emoji, "👩‍💻").or_else(|| neutral_fallback(emoji, "😀"));
        if let Some(id) = han_id
            && !fonts.fallback_families(han).any(|family| family == id)
        {
            fonts.append_fallbacks(han, std::iter::once(id));
        }
        if let Some(id) = emoji_id {
            prefer_generic(fonts, GenericFamily::Emoji, id);
        }
        install_regional(
            text,
            registry,
            &mut sources,
            CjkFallbackPreset::for_current_platform(),
        );
    }

    type Sources = HashMap<ContentDigest, Vec<(u32, FamilyId)>>;

    fn paths_match(left: &std::path::Path, right: &std::path::Path) -> bool {
        #[cfg(windows)]
        {
            fn normalize_windows_path(path: &std::path::Path) -> String {
                let raw = path.to_string_lossy();
                let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
                    format!(r"\\{unc}")
                } else if let Some(local) = raw.strip_prefix(r"\\?\") {
                    local.to_owned()
                } else {
                    raw.into_owned()
                };
                stripped.replace('/', r"\").to_lowercase()
            }
            left == right || normalize_windows_path(left) == normalize_windows_path(right)
        }
        #[cfg(not(windows))]
        {
            left == right
        }
    }

    fn lazy_family(
        fonts: &mut Collection,
        registry: &FontRegistry,
        query: &FontQuery,
        sample: Option<&str>,
    ) -> Option<FamilyId> {
        let face: LocatedFace = registry.locate(query, &NoopCheckpoint).ok().flatten()?;
        let path = face.provenance().path()?;
        let family = face
            .metadata()
            .families
            .iter()
            .filter_map(|family| fonts.family_by_name(&family.name))
            .find(|family| {
                family.fonts().iter().any(|font| {
                    matches!(font.source().kind(), SourceKind::Path(source) if paths_match(source.as_ref(), path))
                        && font.index() == face.face_index()
                })
            })?;
        if let Some(sample) = sample
            && !face.covers_cluster(sample, &NoopCheckpoint).ok()?
        {
            return None;
        }
        Some(family.id())
    }

    fn fallback_family(
        fonts: &mut Collection,
        registry: &FontRegistry,
        sources: &mut Sources,
        font: Option<&FontQuery>,
        sample: &str,
    ) -> Option<FamilyId> {
        if let Some(id) = font.and_then(|query| lazy_family(fonts, registry, query, Some(sample))) {
            return Some(id);
        }
        let query = ClusterQuery {
            font,
            ..ClusterQuery::new(sample)
        };
        let resolved = registry
            .resolve_fallback(&query, &NoopCheckpoint)
            .ok()
            .flatten()?;
        family_for_face(fonts, sources, &resolved.face)
    }

    const REGIONS: [(CjkLocale, &str, CjkScript); 4] = [
        (CjkLocale::ZhHans, "zh-CN", CjkScript::SimplifiedChinese),
        (
            CjkLocale::ZhHant,
            "zh-Hant-TW",
            CjkScript::TraditionalChinese,
        ),
        (CjkLocale::Ja, "ja-JP", CjkScript::Japanese),
        (CjkLocale::Ko, "ko-KR", CjkScript::Korean),
    ];

    fn regional_query(language: &str, script: CjkScript, preset: CjkFallbackPreset) -> FontQuery {
        let mut query =
            FontQuery::default().with_cjk_fallback(script, NativeGeneric::SansSerif, preset);
        query.language = Some(language.to_owned());
        query.family_fallback = Some(NativeGeneric::SansSerif);
        query
    }

    pub(in crate::session) fn apply_display_scale(
        text: &mut TextLayoutCache,
        scale: f32,
        applied: &mut Option<DisplayDensity>,
    ) -> bool {
        let preset = CjkFallbackPreset::for_current_platform_scale(scale);
        if *applied == Some(preset.density()) {
            return false;
        }
        let Ok(registry) = registry_for_density(preset.density()) else {
            return false;
        };
        install_regional(text, &registry, &mut Sources::new(), preset);
        *applied = Some(preset.density());
        true
    }

    fn install_regional(
        text: &mut TextLayoutCache,
        registry: &FontRegistry,
        sources: &mut Sources,
        preset: CjkFallbackPreset,
    ) {
        let fonts = text.font_collection_mut();
        let regional = REGIONS.map(|(locale, language, script)| {
            let query = regional_query(language, script, preset);
            let family = fallback_family(fonts, registry, sources, Some(&query), "一")
                .and_then(|id| fonts.family(id));
            (locale, family)
        });
        for (locale, family) in regional {
            let preferred = family.as_ref().map(|family| family.name());
            text.set_fallback_families(locale, preferred.as_slice());
        }
    }

    fn prefer_generic(fonts: &mut Collection, generic: GenericFamily, id: FamilyId) {
        if fonts.generic_families(generic).next() != Some(id) {
            let previous: Vec<_> = fonts
                .generic_families(generic)
                .filter(|&family| family != id)
                .collect();
            fonts.set_generic_families(generic, std::iter::once(id).chain(previous));
        }
    }

    fn family_for_face(
        fonts: &mut Collection,
        sources: &mut Sources,
        face: &ResolvedFace,
    ) -> Option<FamilyId> {
        if let Some(path) = face.provenance().path()
            && let Some(family) = face
                .metadata()
                .families
                .iter()
                .filter_map(|family| fonts.family_by_name(&family.name))
                .find(|family| family.fonts().iter().any(|font| {
                    matches!(font.source().kind(), SourceKind::Path(source) if paths_match(source.as_ref(), path))
                        && (!face.bytes().starts_with(b"ttcf") || font.index() == face.face_index())
                }))
        {
            return Some(family.id());
        }

        sources
            .entry(face.content_digest())
            .or_insert_with(|| {
                fonts
                    .register_fonts(Blob::new(face.data().shared_bytes()), None)
                    .into_iter()
                    .flat_map(|(id, faces)| faces.into_iter().map(move |font| (font.index(), id)))
                    .collect()
            })
            .iter()
            .find_map(|&(index, id)| (index == face.face_index()).then_some(id))
    }

    #[cfg(test)]
    mod tests {
        use super::super::tests::shape_face;
        use super::*;

        #[test]
        fn path_matching_handles_windows_verbatim_and_case_differences() {
            let plain = std::path::Path::new(r"C:\WINDOWS\FONTS\ARIAL.TTF");
            let verbatim = std::path::Path::new(r"\\?\C:\Windows\Fonts\arial.ttf");
            #[cfg(windows)]
            assert!(paths_match(plain, verbatim));
            #[cfg(not(windows))]
            assert!(!paths_match(plain, verbatim));
        }

        #[test]
        fn display_density_reinstalls_regional_faces_only_on_transitions() {
            let mut text = text_cache();
            let mut applied = Some(DisplayDensity::Standard);
            for (scale, density, changed) in [
                (1.0, DisplayDensity::Standard, false),
                (2.0, DisplayDensity::High, true),
                (2.0, DisplayDensity::High, false),
                (1.0, DisplayDensity::Standard, true),
                (1.0, DisplayDensity::Standard, false),
            ] {
                let before = text.font_scope();
                assert_eq!(apply_display_scale(&mut text, scale, &mut applied), changed);
                assert_eq!(applied, Some(density));
                assert_eq!(before != text.font_scope(), changed);
                if changed {
                    let preset = CjkFallbackPreset::for_current_platform_scale(scale);
                    let registry = registry_for_density(density).unwrap();
                    let mut expected = TextLayoutCache::with_system_fonts();
                    install_regional(&mut expected, &registry, &mut Sources::new(), preset);
                    for (locale, _, _) in REGIONS {
                        assert_eq!(
                            text.fallback_families(locale).next(),
                            expected.fallback_families(locale).next()
                        );
                    }
                }
            }
        }

        #[test]
        fn regional_queries_use_the_ordered_platform_preset() {
            for scale in [1.0, 1.5] {
                let preset = CjkFallbackPreset::for_current_platform_scale(scale);
                for (_, language, script) in REGIONS {
                    let query = regional_query(language, script, preset);
                    assert_eq!(query.language.as_deref(), Some(language));
                    assert_eq!(query.family_fallback, Some(NativeGeneric::SansSerif));
                    let expected = preset.families(script, NativeGeneric::SansSerif);
                    assert!(!expected.is_empty());
                    assert_eq!(
                        query.families,
                        FontQuery::new(expected.iter().copied()).families
                    );
                }
            }
        }

        #[test]
        fn locating_system_faces_does_not_admit_font_bytes() {
            let Ok(registry) = platform_registry() else {
                return;
            };
            assert_eq!(
                registry.resident_eviction_policy(),
                ResidentEvictionPolicy::EvictLru
            );
            assert_eq!(registry.limits().max_bytes, 32 * 1024 * 1024);
            let mut cache = TextLayoutCache::with_system_fonts();
            let before = registry.resident_font_bytes();
            let query = generic_query(NativeGeneric::SystemUi, None);
            let fonts = cache.font_collection_mut();
            if let Some(id) = lazy_family(fonts, &registry, &query, Some("A")) {
                let mut sources = Sources::new();
                assert_eq!(
                    fallback_family(fonts, &registry, &mut sources, Some(&query), "A"),
                    Some(id)
                );
                assert!(sources.is_empty());
            }
            assert_eq!(registry.resident_font_bytes(), before);
        }

        #[test]
        fn admitted_faces_shape_primary_and_han_from_supplied_bytes() {
            let latin = ttf_noto_sans::REGULAR;
            let existing = font_test_data::TINOS_SUBSET;
            let han = font_test_data::AHEM;
            let catalog = Catalog::builder()
                .with_source(latin.to_vec())
                .with_source(han.to_vec())
                .build(&NoopCheckpoint)
                .unwrap();
            let registry = FontRegistry::new(catalog);
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(existing);
            install_platform_faces(&mut cache, &registry);
            for locale in [None, Some("ja-JP")] {
                assert!(
                    shape_face(&mut cache, "A", "system-ui", locale)
                        .unwrap()
                        .data
                        .data()
                        == latin
                );
                assert!(
                    shape_face(&mut cache, "一", "sans-serif", locale)
                        .unwrap()
                        .data
                        .data()
                        == han
                );
            }
        }

        #[test]
        fn system_policy_shapes_available_native_fonts() {
            use super::super::{FontPolicy, text_cache};

            let Ok(registry) = platform_registry() else {
                return;
            };
            let locale = sys_locale::get_locale();
            let primary = generic_query(NativeGeneric::SystemUi, None);
            let has_native_primary = registry
                .resolve(&primary, &NoopCheckpoint)
                .is_ok_and(|matched| matched.is_some());
            let mut baseline = TextLayoutCache::with_system_fonts();
            let mut cache = text_cache(FontPolicy::default());

            for (sample, family, platform_available) in [
                ("A", "system-ui", has_native_primary),
                (
                    "一",
                    "sans-serif",
                    has_native_cluster(&registry, "一", locale.as_deref()),
                ),
                (
                    "😀",
                    "sans-serif",
                    has_native_cluster(&registry, "😀", locale.as_deref()),
                ),
            ] {
                let previous = shape_face(&mut baseline, sample, family, locale.as_deref());
                if platform_available || previous.is_some() {
                    let face = shape_face(&mut cache, sample, family, locale.as_deref())
                        .unwrap_or_else(|| panic!("missing native glyph for {sample:?}"));
                    assert!(
                        face.data.data() != ttf_noto_sans::REGULAR
                            || previous
                                .is_some_and(|face| face.data.data() == ttf_noto_sans::REGULAR),
                        "bundled fallback used for {sample:?}"
                    );
                }
            }
        }

        #[test]
        fn shared_generic_and_regional_faces_follow_each_text_locale() {
            use std::sync::Arc;

            use fret_core::{
                NodeKind, NodeStyle, UiTree,
                layout::{Direction, LayoutPass, ViewportMetrics},
                paint::{PaintCache, extract_draw_list},
                text::{RichText, TextSpan},
            };
            use fret_render::DrawList;

            let Ok(registry) = platform_registry() else {
                return;
            };
            let Some(neutral) = registry
                .resolve(
                    &generic_query(NativeGeneric::SansSerif, None),
                    &NoopCheckpoint,
                )
                .ok()
                .flatten()
            else {
                return;
            };
            let sample = "一";
            let locales = ["zh-CN", "ja-JP"];
            let mut cache = TextLayoutCache::with_system_fonts();
            install_platform_faces(&mut cache, &registry);
            let fonts = cache.font_collection_mut();
            let mut sources = Sources::new();
            let neutral_id = family_for_face(fonts, &mut sources, &neutral.face).unwrap();
            assert_eq!(
                fonts.generic_families(GenericFamily::SansSerif).next(),
                Some(neutral_id)
            );
            let regional = locales.map(|language| {
                let script = CjkScript::from_language(language).unwrap();
                let query =
                    regional_query(language, script, CjkFallbackPreset::for_current_platform());
                let family = fallback_family(fonts, &registry, &mut sources, Some(&query), sample)?;
                fonts.family(family)
            });
            // A font registered by the application can also cover Han in the shared stack.
            let han = font_test_data::AHEM;
            assert_eq!(cache.register_font_bytes(han), 1);

            let rich = Arc::new(RichText {
                text: sample.into(),
                spans: vec![TextSpan {
                    range: 0..sample.len(),
                    font_family: Some("sans-serif".into()),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::RichText(rich), NodeStyle::default());
            let mut draw = DrawList::new();
            for i in [0, 1, 0] {
                let Some(family) = &regional[i] else {
                    continue;
                };
                let expected = shape_face(&mut cache, sample, family.name(), Some(locales[i]))
                    .unwrap()
                    .clone();
                tree.set_root_language(Direction::Ltr, Some(locales[i].into()));
                tree.layout(
                    LayoutPass::new(ViewportMetrics::new([120.0, 40.0])).with_text(&mut cache, 1.0),
                );
                extract_draw_list(
                    &tree,
                    root,
                    &mut cache,
                    &mut PaintCache::new(),
                    1.0,
                    &mut draw,
                );
                let [glyph] = draw.glyphs() else {
                    panic!("expected one glyph for {}", locales[i]);
                };
                assert_ne!(glyph.key.glyph_id, 0);
                let actual = &cache.font(glyph.key.font_id).unwrap().face;
                assert_eq!(
                    (actual.data.id(), actual.index),
                    (expected.data.id(), expected.index),
                    "{} must use {}",
                    locales[i],
                    family.name(),
                );
            }
        }

        fn has_native_cluster(
            registry: &FontRegistry,
            sample: &str,
            language: Option<&str>,
        ) -> bool {
            let query = ClusterQuery {
                language,
                ..ClusterQuery::new(sample)
            };
            registry
                .resolve_fallback(&query, &NoopCheckpoint)
                .is_ok_and(|matched| matched.is_some())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_only_has_exactly_the_configured_bundled_families() {
        let mut cache = text_cache(FontPolicy::BundledOnly);
        #[cfg(feature = "bundled-fonts")]
        {
            assert!(cache.font_collection_mut().family_names().eq(["Noto Sans"]));
            let face = shape_face(&mut cache, "A", "sans-serif", None).unwrap();
            assert!(face.data.data() == ttf_noto_sans::REGULAR);
        }
        #[cfg(not(feature = "bundled-fonts"))]
        assert!(!cache.has_fonts());
    }

    #[cfg(any(feature = "system-fonts", feature = "bundled-fonts"))]
    pub(super) fn shape_face<'a>(
        cache: &'a mut TextLayoutCache,
        sample: &str,
        family: &str,
        locale: Option<&str>,
    ) -> Option<&'a fret_core::text::FontData> {
        use fret_core::{NodeKind, NodeStyle, UiTree, layout::Direction, text::TextStyle};

        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Text(sample.into()), NodeStyle::default());
        let style = TextStyle::default().with(|style| {
            style.font_family = family.into();
            style.locale = locale.map(Into::into);
        });
        let glyph = cache
            .shape_glyph_runs(
                (tree.id(), node),
                sample,
                style.resolve(Direction::Ltr, None, 16.0),
                None,
                1.0,
            )
            .first()?
            .key;
        if glyph.glyph_id == 0 {
            return None;
        }
        cache.font(glyph.font_id).map(|font| &font.face)
    }
}
