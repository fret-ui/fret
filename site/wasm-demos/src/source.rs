use std::sync::Arc;

use fret_data::{
    BlueprintError, SandboxPolicy, UiBlueprint, ValidationIssue,
    asset::{
        AssetBytes, AssetProvider, AssetUri, CompositeAssetProvider, LoadOutcome,
        MemoryAssetProvider, load_blueprint_with_policy,
    },
};
use fret_syntax::ParseLimits;
use fret_ui_assets::BuiltinAssetProvider;
use serde::Serialize;

const ENTRY: &str = "demo.fret";

pub(crate) const PARSE_LIMITS: ParseLimits = ParseLimits {
    max_bytes: crate::editor::MAX_SOURCE_BYTES as u32,
    max_depth: 64,
    max_errors: 32,
};

#[derive(Serialize)]
pub(crate) struct Diagnostic {
    start: usize,
    end: usize,
    file: Option<String>,
    code: String,
    message: String,
}

impl From<BlueprintError> for Diagnostic {
    fn from(error: BlueprintError) -> Self {
        let file = error.diagnostics.first().and_then(|d| d.uri.as_deref());
        Self {
            start: error.span.start,
            end: error.span.start + error.span.len,
            file: file.filter(|uri| *uri != ENTRY).map(str::to_owned),
            code: "Blueprint".into(),
            message: error.message,
        }
    }
}

impl From<ValidationIssue> for Diagnostic {
    fn from(issue: ValidationIssue) -> Self {
        Self {
            start: issue.span.start,
            end: issue.span.start + issue.span.len,
            file: None,
            code: format!("{:?}", issue.kind),
            message: issue.message,
        }
    }
}

pub(crate) fn read(
    code: &str,
    policy: &SandboxPolicy,
    ui_font: &Arc<[u8]>,
    mono_font: &Arc<[u8]>,
) -> Result<UiBlueprint, Vec<Diagnostic>> {
    let parsed = fret_syntax::parse_with_limits(code, PARSE_LIMITS);
    if !parsed.is_ok() {
        return Err(parsed
            .diagnostics()
            .iter()
            .map(|d| Diagnostic {
                start: d.range.start as usize,
                end: d.range.end as usize,
                file: None,
                code: format!("{:?}", d.code),
                message: d.message.clone(),
            })
            .collect());
    }
    let blueprint = || -> Result<_, BlueprintError> {
        let invalid_asset = |error: &dyn std::error::Error| {
            BlueprintError::new(Default::default(), error.to_string())
        };
        let builtins = BuiltinAssetProvider::new();
        let mut memory = MemoryAssetProvider::new(builtins.package_roots().clone());
        memory
            .insert(ENTRY, AssetBytes::Shared(Arc::from(code.as_bytes())))
            .map_err(|error| invalid_asset(&error))?;
        for (uri, bytes) in [
            ("@fret_ui/app/fonts/InterVariable.ttf", ui_font),
            ("@fret_ui/studio/fonts/InterVariable.ttf", ui_font),
            ("@fret_ui/app/fonts/JetBrainsMonoVariable.ttf", mono_font),
        ] {
            memory
                .insert(uri, AssetBytes::Shared(Arc::clone(bytes)))
                .map_err(|error| invalid_asset(&error))?;
        }
        let mut provider =
            CompositeAssetProvider::new(memory, builtins).map_err(|error| invalid_asset(&error))?;
        let uri = AssetUri::new(ENTRY).map_err(|error| invalid_asset(&error))?;
        match load_blueprint_with_policy(&mut provider, &uri, policy)? {
            LoadOutcome::Ready(blueprint) => Ok(blueprint),
            _ => Err(BlueprintError::new(
                Default::default(),
                "Asset load pending",
            )),
        }
    };
    blueprint().map_err(|error| vec![error.into()])
}

pub(crate) fn grant_assets(policy: &mut SandboxPolicy) {
    policy.allow_asset(ENTRY);
    for package in [
        "@fret_ui/app",
        "@fret_ui/studio",
        "@fret_ui/icons",
        "@fret_ui/game",
        "@fret_ui/hud_recipes",
        "@fret_ui/stories",
    ] {
        policy
            .allow_asset(format!("{package}/fret.toml"))
            .allow_asset_prefix(format!("{package}/src"));
    }
    for path in [
        "@fret_ui/app/cues",
        "@fret_ui/app/fonts",
        "@fret_ui/app/locales",
        "@fret_ui/studio/fonts",
        "@fret_ui/studio/locales",
        "@fret_ui/icons/assets",
        "@fret_ui/stories/assets",
    ] {
        policy.allow_asset_prefix(path);
    }
}
