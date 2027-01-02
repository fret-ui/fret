use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use fret_core::{
    SeatId, UiTree,
    layout::{Direction, ViewportMetrics},
    text::{Blob, TextLayoutCache},
};
use fret_data::{
    ColorScheme, DataStore, PathOrigin, SurfaceEnvironment,
    blueprint::BlueprintManifest,
    i18n::{InputPrompt, L10nRequest, Localizer},
    runtime::FretBundle,
    runtime::MountedBundle,
};
use fret_tooling::oracle::OracleRepro;
use serde::Serialize;

use super::{
    CliResult, PreviewOptions, PreviewReport, PreviewTheme, RUNTIME_PHASES, data::host_path,
};

#[derive(Debug, Serialize)]
pub(super) struct Fixture {
    logical_size: [u32; 2],
    pub(super) pixel_size: [u32; 2],
    pub(super) scale: f32,
    theme: PreviewTheme,
    font: &'static str,
    locale: &'static str,
    rtl: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    reduced_motion: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    reduced_transparency: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) crisp_edges: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    coarse: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) allow_infinite_motion: bool,
    pseudo_l10n: bool,
    pub(super) frames: u32,
    pub(super) sampled_frames: u32,
    text_scale: f32,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) input_roles: BTreeMap<String, SeatId>,
    step_ms: u32,
}

impl Fixture {
    pub(super) fn new(options: &PreviewOptions) -> CliResult<Self> {
        if !options.scale.is_finite() || options.scale <= 0.0 || options.size.contains(&0) {
            return Err("preview size and scale must be finite and positive".into());
        }
        if !options.text_scale.is_finite()
            || options.text_scale <= 0.0
            || options.text_scale > f32::MAX / 16.0
        {
            return Err("preview text scale must yield a finite, positive root font size".into());
        }
        let pixels = options
            .size
            .map(|size| (f64::from(size) * f64::from(options.scale)).round());
        // Bound the raster target and the larger working image used for compositing.
        if !pixels.into_iter().all(|n| (1.0..=8192.0).contains(&n))
            || pixels[0] * pixels[1] > 16_777_216.0
        {
            return Err(
                "preview requires 1–8192 physical pixels per side and at most 16 Mi pixels".into(),
            );
        }
        let locale = match (options.rtl, options.pseudo_l10n) {
            (false, false) => "en-US",
            (true, false) => "ar",
            (false, true) => "en-XA",
            (true, true) => "ar-XB",
        };
        Ok(Self {
            logical_size: options.size,
            pixel_size: pixels.map(|n| n as u32),
            scale: options.scale,
            theme: options.theme,
            font: "Noto Sans",
            locale,
            rtl: options.rtl,
            reduced_motion: options.reduced_motion,
            reduced_transparency: options.reduced_transparency,
            crisp_edges: options.crisp_edges,
            coarse: options.coarse,
            allow_infinite_motion: options.allow_infinite_motion,
            pseudo_l10n: options.pseudo_l10n,
            // The follow-up frames also flush bindings that sample the preceding layout.
            frames: 3,
            sampled_frames: 0,
            text_scale: options.text_scale,
            input_roles: options.input_roles.clone(),
            step_ms: 16,
        })
    }

    pub(super) fn oracle_repro(&self) -> OracleRepro {
        let theme = match self.theme {
            PreviewTheme::Light => "light",
            PreviewTheme::Dark => "dark",
            PreviewTheme::HighContrast => "high-contrast",
        };
        OracleRepro::new(
            self.logical_size,
            theme.into(),
            self.text_scale,
            self.frames,
            self.sampled_frames,
            Vec::new(),
        )
    }

    pub(super) fn step_seconds(&self) -> f32 {
        self.step_ms as f32 / 1000.0
    }

    pub(super) fn environment(&self, viewport: ViewportMetrics) -> SurfaceEnvironment {
        let mut env = SurfaceEnvironment::new(viewport, self.scale, self.scale)
            .with_font_scale(self.text_scale);
        env.color_scheme = Some(match self.theme {
            PreviewTheme::Light => ColorScheme::Light,
            PreviewTheme::Dark | PreviewTheme::HighContrast => ColorScheme::Dark,
        });
        env.pointer_coarse = self.coarse;
        env.reduced_motion = self.reduced_motion.then_some(true);
        env.reduced_transparency = self.reduced_transparency;
        env.high_contrast = matches!(self.theme, PreviewTheme::HighContrast);
        env
    }

    pub(super) fn rtl(&self) -> bool {
        self.rtl
    }

    pub(super) fn install_locale(&self, tree: &mut UiTree, store: &mut DataStore) -> Localizations {
        self.install_locale_with(tree, store, self.rtl, 0)
    }

    pub(super) fn set_live_rtl(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        rtl: bool,
        revision: u64,
    ) {
        let _ = self.install_locale_with(tree, store, rtl, revision);
    }

    fn install_locale_with(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        rtl: bool,
        revision: u64,
    ) -> Localizations {
        let direction = if rtl { Direction::Rtl } else { Direction::Ltr };
        let locale = match (rtl, self.pseudo_l10n) {
            (false, false) => "en-US",
            (true, false) => "ar",
            (false, true) => "en-XA",
            (true, true) => "ar-XB",
        };
        tree.set_root_language(direction, Some(locale.into()));
        let lookups = Localizations::default();
        let localizer = FixtureLocalizer {
            revision,
            locale,
            direction,
            lookups: Arc::clone(&lookups),
        };
        store.set_localizer(Some(Box::new(localizer)));
        lookups
    }
}

pub(super) fn text_cache() -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    let mut builtin = fret_ui_assets::BuiltinAssetProvider::new();
    for uri in [
        "@fret_ui/app/fonts/InterVariable.ttf",
        "@fret_ui/app/fonts/JetBrainsMonoVariable.ttf",
    ] {
        if let fret_data::asset::AssetStatus::Ready { bytes, .. } =
            fret_data::asset::AssetProvider::fetch(&mut builtin, uri)
        {
            let blob = match bytes {
                fret_data::asset::AssetBytes::Static(bytes) => Blob::new(Arc::new(bytes)),
                fret_data::asset::AssetBytes::Shared(bytes) => Blob::new(Arc::new(bytes)),
            };
            text.register_font_blob(blob);
        }
    }
    text.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    text
}

pub(super) type Localizations = Arc<Mutex<BTreeSet<String>>>;

struct FixtureLocalizer {
    revision: u64,
    locale: &'static str,
    direction: Direction,
    lookups: Localizations,
}

impl Localizer for FixtureLocalizer {
    fn revision(&self) -> u64 {
        self.revision
    }

    fn locale(&self) -> &str {
        self.locale
    }

    fn direction(&self) -> Direction {
        self.direction
    }

    fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
        false
    }

    fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
        self.lookups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(action.to_owned());
        None
    }
}

pub(super) fn missing_host_data<'a>(
    manifest: &'a BlueprintManifest,
    mounted: &MountedBundle,
    store: &DataStore,
    mock: &BTreeSet<String>,
) -> BTreeSet<&'a str> {
    manifest
        .read_paths()
        .iter()
        .filter_map(|path| {
            let name = path.name().as_str();
            (!path.instance_local()
                && host_path(name)
                && !mock.contains(name)
                && store.find_path(name).is_some_and(|id| {
                    store.origin(id) == Some(PathOrigin::Host) && mounted.reads_path(id)
                }))
            .then_some(name)
        })
        .collect()
}

pub(super) fn report_limits(
    report: &mut PreviewReport,
    missing: &BTreeSet<&str>,
    localizations: &Localizations,
    bundle: Option<&FretBundle>,
) {
    for &name in missing {
        report.limit(RUNTIME_PHASES, "host_data", name, None);
    }
    let lookups = localizations
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for lookup in lookups.iter() {
        report.limit(RUNTIME_PHASES, "input_prompt", lookup, None);
    }
    if report.fixture.pseudo_l10n
        && let Some(bundle) = bundle
    {
        let mut locales = (0..=u16::MAX)
            .map_while(|id| bundle.locale(id))
            .filter(|locale| !locale.is_empty())
            .peekable();
        let locale = report.fixture.locale;
        if locales.peek().is_some() && !locales.any(|entry| entry.eq_ignore_ascii_case(locale)) {
            report.limit(RUNTIME_PHASES, "localization_catalog", locale, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mocked_extern_data_decodes_nested_aliases_and_rejects_conflicting_paths() {
        let blueprint = fret_data::blueprint::parse_blueprint(
            r#"@fret(1)
type Code = String
struct Credentials { code: Code }
struct Account { credentials: Credentials }
extern readonly direct: Code = "host.direct"
extern readonly account: Account = "host.account"
extern readonly label: String = "host.label"
export component Main() { row() }
"#,
        )
        .unwrap();
        let compiled = blueprint.compile(&[]).unwrap();
        let mut store = DataStore::new();
        let nested = serde_json::json!({
            "host": {
                "direct": "token",
                "account": {"credentials": {"code": "nested"}},
                "label": "visible"
            }
        });
        super::super::data::install(&mut store, &compiled, Some(&nested)).unwrap();
        for name in ["host.direct", "host.account", "host.label"] {
            let path = store.find_path(name).unwrap();
            assert!(store.public_value(path).is_some(), "{name}");
        }

        let mut flat_store = DataStore::new();
        let flat = serde_json::json!({
            "host.direct": "token",
            "host.account": {"credentials": {"code": "nested"}},
            "host.label": "visible"
        });
        super::super::data::install(&mut flat_store, &compiled, Some(&flat)).unwrap();
        let conflicting = serde_json::json!({
            "host.account": {"credentials": {"code": "nested"}},
            "host.account.credentials.code": "nested"
        });
        let err = super::super::data::install(&mut flat_store, &compiled, Some(&conflicting))
            .unwrap_err()
            .to_string();
        assert!(err.contains("conflicting assignments"), "{err}");
    }
}
