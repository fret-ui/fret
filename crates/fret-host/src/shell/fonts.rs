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
mod system {
    use std::collections::HashMap;

    use fontique::{Collection, FallbackKey, FamilyId, Script, SourceKind};
    use fonttide::{
        Catalog, ClusterQuery, ContentDigest, FontLimits, FontQuery, FontRegistry,
        GenericFamily as NativeGeneric, NoopCheckpoint, PlatformCatalog, ResolvedFace,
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
        let platform = PlatformCatalog::open(&NoopCheckpoint)?;
        // Large installed collections can serve through Fontique's existing path-backed sources.
        let limits = FontLimits {
            max_bytes: 32 * 1024 * 1024,
            ..FontLimits::default()
        };
        let catalog = Catalog::builder()
            .with_limits(limits)
            .with_platform(platform)
            .build(&NoopCheckpoint)?;
        Ok(FontRegistry::new(catalog))
    }

    fn generic_query(generic: NativeGeneric, language: Option<&str>) -> FontQuery {
        let mut query = FontQuery::new([generic]);
        query.language = language.map(str::to_owned);
        query
    }

    fn install_platform_faces(text: &mut TextLayoutCache, registry: &FontRegistry) {
        let fonts = text.font_collection_mut();
        // Every window shares these generic families regardless of its locale.
        let primary = |generic| {
            registry
                .resolve(&generic_query(generic, None), &NoopCheckpoint)
                .ok()
                .flatten()
                .map(|matched| matched.face)
        };
        let ui = primary(NativeGeneric::SystemUi);
        let sans = primary(NativeGeneric::SansSerif);
        let mut sources = HashMap::new();
        for (face, generics) in [
            (
                ui.as_ref().or(sans.as_ref()),
                &[GenericFamily::SystemUi, GenericFamily::UiSansSerif][..],
            ),
            (
                sans.as_ref().or(ui.as_ref()),
                &[GenericFamily::SansSerif][..],
            ),
        ] {
            if let Some(id) = face.and_then(|face| family_for_face(fonts, &mut sources, face)) {
                for &generic in generics {
                    prefer_generic(fonts, generic, id);
                }
            }
        }

        let fallback = |query: ClusterQuery<'_>| {
            registry
                .resolve_fallback(&query, &NoopCheckpoint)
                .ok()
                .flatten()
                .map(|matched| matched.face)
        };
        let neutral_fallback = |sample| {
            fallback(ClusterQuery {
                base: ui.as_ref().or(sans.as_ref()),
                ..ClusterQuery::new(sample)
            })
        };
        let han = FallbackKey::from(HAN);
        if let Some(id) =
            neutral_fallback("一").and_then(|face| family_for_face(fonts, &mut sources, &face))
            && !fonts.fallback_families(han).any(|family| family == id)
        {
            fonts.append_fallbacks(han, std::iter::once(id));
        }
        if let Some(id) = neutral_fallback("👩‍💻")
            .or_else(|| neutral_fallback("😀"))
            .and_then(|face| family_for_face(fonts, &mut sources, &face))
        {
            prefer_generic(fonts, GenericFamily::Emoji, id);
        }

        let regional = [
            (CjkLocale::ZhHans, "zh-CN"),
            (CjkLocale::ZhHant, "zh-Hant-TW"),
            (CjkLocale::Ja, "ja-JP"),
            (CjkLocale::Ko, "ko-KR"),
        ]
        .map(|(locale, language)| {
            let font = generic_query(NativeGeneric::SansSerif, Some(language));
            let family = fallback(ClusterQuery {
                font: Some(&font),
                ..ClusterQuery::new("一")
            })
            .and_then(|face| family_for_face(fonts, &mut sources, &face))
            .and_then(|id| fonts.family(id));
            (locale, family)
        });
        for (locale, family) in regional {
            if let Some(family) = family {
                text.set_fallback_families(locale, &[family.name()]);
            }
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
        sources: &mut HashMap<ContentDigest, Vec<(u32, FamilyId)>>,
        face: &ResolvedFace,
    ) -> Option<FamilyId> {
        if let Some(path) = face.provenance().path()
            && let Some(family) = face
                .metadata()
                .families
                .iter()
                .filter_map(|family| fonts.family_by_name(&family.name))
                .find(|family| family.fonts().iter().any(|font| {
                    matches!(font.source().kind(), SourceKind::Path(source) if source.as_ref() == path)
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
        fn admitted_faces_shape_primary_and_han_from_supplied_bytes() {
            let latin = ttf_noto_sans::REGULAR;
            let existing =
                include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");
            let han = include_bytes!("../../../fret-wgpu/tests/fixtures/atlas_cjk.otf");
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
            let regional = locales.map(|locale| {
                let font = generic_query(NativeGeneric::SansSerif, Some(locale));
                registry
                    .resolve_fallback(
                        &ClusterQuery {
                            font: Some(&font),
                            ..ClusterQuery::new(sample)
                        },
                        &NoopCheckpoint,
                    )
                    .ok()
                    .flatten()
            });
            let mut cache = TextLayoutCache::with_system_fonts();
            install_platform_faces(&mut cache, &registry);
            let fonts = cache.font_collection_mut();
            let mut sources = HashMap::new();
            let neutral_id = family_for_face(fonts, &mut sources, &neutral.face).unwrap();
            assert_eq!(
                fonts.generic_families(GenericFamily::SansSerif).next(),
                Some(neutral_id)
            );
            let regional = regional.map(|matched| {
                let family = family_for_face(fonts, &mut sources, &matched?.face)?;
                fonts.family(family)
            });
            // A font registered by the application can also cover Han in the shared stack.
            let han = include_bytes!("../../../fret-wgpu/tests/fixtures/atlas_cjk.otf");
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

    #[cfg(not(feature = "system-fonts"))]
    #[test]
    fn default_policy_uses_only_compiled_font_sources() {
        assert_eq!(FontPolicy::default(), FontPolicy::SystemFallback);
        assert_eq!(
            text_cache(FontPolicy::default()).has_fonts(),
            cfg!(feature = "bundled-fonts")
        );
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
