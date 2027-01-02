use std::sync::Arc;

use fret_data::{
    BlueprintError, SandboxPolicy, UiBlueprint, ValidationIssue,
    asset::{
        AssetBytes, AssetDirectory, AssetDiscovery, AssetProvider, AssetStatus, AssetUri,
        CompositeAssetProvider, LoadOutcome, MemoryAssetProvider, PackageRoots,
        load_blueprint_with_policy,
    },
};
use fret_syntax::ParseLimits;
use fret_ui_assets::BuiltinAssetProvider;
use serde::Serialize;

const ENTRY: &str = "demo.fret";

const PACKAGES: [(&str, &str); 6] = [
    ("@fret_ui/app", "fret-ui-app"),
    ("@fret_ui/studio", "fret-ui-studio"),
    ("@fret_ui/icons", "fret-ui-icons"),
    ("@fret_ui/game", "fret-ui-game"),
    ("@fret_ui/hud_recipes", "recipes/hud"),
    ("@fret_ui/stories", "@fret_ui/stories"),
];

fn synthetic_manifest(code: &str) -> Option<String> {
    let mut deps = String::new();
    for (pkg, dir) in PACKAGES {
        let imported = code.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("import ")
                && (trimmed.contains(&format!("\"{pkg}\""))
                    || trimmed.contains(&format!("\"{pkg}/")))
        });
        if imported {
            deps.push_str(&format!("\"{pkg}\" = {{ path = \"{dir}\" }}\n"));
        }
    }
    let references_png = code.contains(".png\"");
    if deps.is_empty() && !references_png {
        return None;
    }
    let mut manifest = format!(
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nrole = \"app\"\nentry = \"{ENTRY}\"\n"
    );
    if !deps.is_empty() {
        manifest.push_str("\n[dependencies]\n");
        manifest.push_str(&deps);
    }
    Some(manifest)
}

pub(crate) const PARSE_LIMITS: ParseLimits =
    ParseLimits::new(crate::editor::MAX_SOURCE_BYTES as u32, 64, 32);

#[derive(Debug, Serialize)]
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
            start: issue.span().start,
            end: issue.span().start + issue.span().len,
            file: None,
            code: format!("{:?}", issue.kind()),
            message: issue.message().to_owned(),
        }
    }
}

struct WebBuiltinProvider {
    inner: BuiltinAssetProvider,
    roots: PackageRoots,
}

impl WebBuiltinProvider {
    fn new() -> Result<Self, fret_data::asset::PackageRootError> {
        let inner = BuiltinAssetProvider::new();
        let mut roots = PackageRoots::new();
        for id in inner.package_roots().iter() {
            if inner.package_roots().is_library(id) {
                roots.insert_library(id)?;
            } else {
                roots.insert(id)?;
            }
            if id != "@fret_ui/stories"
                && let Some(dir) = inner.package_roots().package_directory(id)
            {
                roots.set_package_directory(id, dir)?;
            }
        }
        Ok(Self { inner, roots })
    }
}

impl AssetProvider for WebBuiltinProvider {
    fn package_roots(&self) -> &PackageRoots {
        &self.roots
    }

    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        self.inner.discover(directory)
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        self.inner.fetch(uri)
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        self.inner.revision(uri)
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
                start: d.range().start as usize,
                end: d.range().end as usize,
                file: None,
                code: format!("{:?}", d.code()),
                message: d.message().to_owned(),
            })
            .collect());
    }
    let blueprint = || -> Result<_, BlueprintError> {
        let invalid_asset = |error: &dyn std::error::Error| {
            BlueprintError::new(Default::default(), error.to_string())
        };
        let builtins = WebBuiltinProvider::new().map_err(|error| invalid_asset(&error))?;
        let mut memory = MemoryAssetProvider::new(builtins.package_roots().clone());
        if let Some(manifest) = synthetic_manifest(code) {
            memory
                .insert(
                    "fret.toml",
                    AssetBytes::Shared(Arc::from(manifest.into_bytes())),
                )
                .map_err(|error| invalid_asset(&error))?;
        }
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
    policy.allow_asset(ENTRY).allow_asset("fret.toml");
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
        "@fret_ui/game/locales",
        "@fret_ui/hud_recipes/locales",
        "@fret_ui/icons/assets",
        "@fret_ui/stories/assets",
    ] {
        policy.allow_asset_prefix(path);
    }
}
