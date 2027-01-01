//! Embedded `.fret` packages for App, Game, Studio, catalog stories, and shared assets.

#![warn(missing_docs)]

use std::sync::OnceLock;

use fret_data::asset::{
    AssetBytes, AssetDirectory, AssetDiscovery, AssetProvider, AssetStatus, AssetUri, PackageRoots,
};
#[cfg(feature = "manifest-json")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "source")]
mod compile;

/// Projects a Menu or PluginMenu fallback branch into App's CommandOptionData and Studio's CommandItem rows.
/// Pass the same host list used for the menu and the key from its fallback event.
/// Bind the returned list to the palette and route its select event to the menu dispatcher.
/// Menu keys must be unique across the tree. Ancestor denials apply to every descendant.
pub fn menu_fallback_commands(items: &fret_data::UiValue, branch: u64) -> fret_data::UiValue {
    use fret_data::UiValue;
    let mut commands = Vec::new();
    let mut stack = vec![(
        items.as_list().unwrap_or_default().iter(),
        String::new(),
        false,
        false,
    )];
    while let Some((siblings, prefix, blocked, included)) = stack.last_mut() {
        let Some(item) = siblings.next() else {
            stack.pop();
            continue;
        };
        let Some(fields) = item.as_object() else {
            continue;
        };
        let (Some(UiValue::U64(id)), Some(label)) = (
            fields.get("id"),
            fields.get("label").and_then(UiValue::as_str),
        ) else {
            continue;
        };
        let disabled = *blocked || fields.get("disabled").and_then(UiValue::as_bool) == Some(true);
        let path = if prefix.is_empty() {
            label.to_owned()
        } else {
            format!("{prefix} / {label}")
        };
        let children = fields
            .get("items")
            .and_then(UiValue::as_list)
            .unwrap_or_default();
        let selected = *included || *id == branch;
        if !children.is_empty() {
            stack.push((children.iter(), path, disabled, selected));
        } else if *included
            && !label.is_empty()
            && fields.get("separator").and_then(UiValue::as_bool) != Some(true)
            && !matches!(
                fields.get("kind").and_then(UiValue::as_str),
                Some("Separator" | "Label" | "Submenu")
            )
        {
            let mut command = std::collections::BTreeMap::from([
                ("id".into(), UiValue::U64(*id)),
                ("label".into(), path.into()),
                ("disabled".into(), disabled.into()),
                (
                    "shortcut".into(),
                    fields.get("shortcut").cloned().unwrap_or_default(),
                ),
                ("icon".into(), UiValue::Null),
                ("keywords".into(), UiValue::Null),
                ("always_visible".into(), UiValue::Bool(false)),
                ("has_submenu".into(), UiValue::Bool(false)),
            ]);
            // App's CommandOptionData has two additional nullable fields.
            if fields.contains_key("variant") {
                command.insert("detail".into(), UiValue::Null);
                command.insert("disabled_reason".into(), UiValue::Null);
            }
            commands.push(UiValue::Object(std::sync::Arc::new(command)));
        }
    }
    UiValue::List(commands.into())
}

/// Format a logical Studio shortcut before assigning it to ToolItem.shortcut.
/// Pass the target platform explicitly for remote or cross-platform previews.
pub fn format_tool_shortcut(chord: &str, macos: bool) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let Some((prefix, key)) = chord.rsplit_once('+') else {
        return Cow::Borrowed(chord);
    };
    if key.is_empty() {
        return Cow::Borrowed(chord);
    }
    let mut modifiers = [false; 4];
    for token in prefix.split('+') {
        let index = if token.eq_ignore_ascii_case("primary") {
            if macos { 3 } else { 0 }
        } else if token.eq_ignore_ascii_case("ctrl") {
            0
        } else if token.eq_ignore_ascii_case("alt") {
            1
        } else if token.eq_ignore_ascii_case("shift") {
            2
        } else if token.eq_ignore_ascii_case("cmd") {
            3
        } else {
            return Cow::Borrowed(chord);
        };
        modifiers[index] = true;
    }
    let names = if macos {
        ["⌃", "⌥", "⇧", "⌘"]
    } else {
        ["Ctrl+", "Alt+", "Shift+", "Cmd+"]
    };
    let mut result = String::with_capacity(chord.len());
    for (present, name) in modifiers.into_iter().zip(names) {
        if present {
            result.push_str(name);
        }
    }
    if key.len() == 1 {
        result.push_str(&key.to_ascii_uppercase());
    } else {
        result.push_str(key);
    }
    Cow::Owned(result)
}

/// Entry point, descriptors, and controller runtime for the App core catalog.
#[cfg(feature = "app-core")]
pub mod app_core {
    pub use fret_base::{
        BaseRuntime, CONTROL_TAGS, builtin_descriptor_catalog as descriptor_catalog,
    };

    /// Canonical URI of the App core entry point.
    pub const ENTRY: &str = "@fret_ui/app/src/core.fret";
}

/// Versioned catalog for a set of packages distributed together.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "manifest-json", derive(Serialize, Deserialize))]
pub struct AssetBundleManifest {
    schema_version: u32,
    bundle_id: String,
    version: String,
    packages: Vec<PackageManifest>,
}

impl AssetBundleManifest {
    /// Groups the packages distributed in a versioned release.
    pub const fn new(
        schema_version: u32,
        bundle_id: String,
        version: String,
        packages: Vec<PackageManifest>,
    ) -> Self {
        Self {
            schema_version,
            bundle_id,
            version,
            packages,
        }
    }

    /// Revision of the manifest format understood by consumers.
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Name shared by releases of this bundle.
    pub fn bundle_id(&self) -> &str {
        &self.bundle_id
    }

    /// Release version of the bundled assets.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Packages shipped together, ordered by ID in the built-in bundle.
    pub fn packages(&self) -> &[PackageManifest] {
        &self.packages
    }
}

#[cfg(feature = "manifest-json")]
impl AssetBundleManifest {
    /// Serializes the manifest in field and list order. Built-in packages and entries
    /// are sorted by package ID and canonical URI, respectively.
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }
}

/// The assets and runtime requirements of one logical package.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "manifest-json", derive(Serialize, Deserialize))]
pub struct PackageManifest {
    package_id: String,
    assets: Vec<AssetEntry>,
    required_kits: Vec<String>,
    l10n_uris: Vec<String>,
    sprite_uris: Vec<String>,
    cue_uris: Vec<String>,
}

impl PackageManifest {
    /// Collects package assets, required kits and referenced resources.
    pub const fn new(
        package_id: String,
        assets: Vec<AssetEntry>,
        required_kits: Vec<String>,
        l10n_uris: Vec<String>,
        sprite_uris: Vec<String>,
        cue_uris: Vec<String>,
    ) -> Self {
        Self {
            package_id,
            assets,
            required_kits,
            l10n_uris,
            sprite_uris,
            cue_uris,
        }
    }

    /// Scoped root used to resolve imports such as `@fret_ui/app`.
    pub fn package_id(&self) -> &str {
        &self.package_id
    }

    /// Fingerprints and metadata for the files in this package.
    pub fn assets(&self) -> &[AssetEntry] {
        &self.assets
    }

    /// Fret crates supplying controller tags used by this package's authored templates.
    pub fn required_kits(&self) -> &[String] {
        &self.required_kits
    }

    /// Canonical URIs of localization resources in this package.
    pub fn l10n_uris(&self) -> &[String] {
        &self.l10n_uris
    }

    /// Both standalone sprite images and atlas descriptors.
    pub fn sprite_uris(&self) -> &[String] {
        &self.sprite_uris
    }

    /// Embedded cues and logical cue identifiers resolved by the host.
    pub fn cue_uris(&self) -> &[String] {
        &self.cue_uris
    }
}

/// A canonical URI and the fingerprint of its exact asset bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "manifest-json", derive(Serialize, Deserialize))]
pub struct AssetEntry {
    uri: String,
    kind: AssetKind,
    content_hash: String,
    #[cfg_attr(feature = "manifest-json", serde(with = "decimal_u64"))]
    revision: u64,
    byte_len: usize,
}

impl AssetEntry {
    /// Records the fingerprint and size of one package asset.
    pub const fn new(
        uri: String,
        kind: AssetKind,
        content_hash: String,
        revision: u64,
        byte_len: usize,
    ) -> Self {
        Self {
            uri,
            kind,
            content_hash,
            revision,
            byte_len,
        }
    }

    /// Package-qualified path used to fetch these bytes.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Role of the file in the package.
    pub const fn kind(&self) -> AssetKind {
        self.kind
    }

    /// Lowercase SHA-256 hex digest.
    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    /// For built-in assets, the first eight SHA-256 bytes interpreted as a big-endian `u64`.
    /// Encoded as a decimal string in the manifest so all 64 bits survive a JSON round-trip.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Size of the exact payload covered by `content_hash`, in bytes.
    pub const fn byte_len(&self) -> usize {
        self.byte_len
    }
}

#[cfg(feature = "manifest-json")]
mod decimal_u64 {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        let text = String::deserialize(deserializer)?;
        let value: u64 = text.parse().map_err(D::Error::custom)?;
        if value.to_string() != text {
            return Err(D::Error::custom("expected canonical decimal revision"));
        }
        Ok(value)
    }
}

/// The format or role of an asset in a bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "manifest-json", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "manifest-json", serde(rename_all = "snake_case"))]
pub enum AssetKind {
    /// Authored `.fret` module containing UI declarations.
    Blueprint,
    /// Localized messages for a package.
    Localization,
    /// Standalone image used by a sprite.
    Sprite,
    /// Descriptor mapping sprite regions into a shared image.
    Atlas,
    /// Embedded cue resource for host playback.
    Cue,
    /// File without a more specific catalog role.
    Other,
}

/// Serves the built-in `@fret_ui` packages from static embedded bytes.
#[derive(Debug)]
pub struct BuiltinAssetProvider {
    roots: &'static PackageRoots,
}

impl BuiltinAssetProvider {
    /// Creates a provider sharing the process-wide table of built-in package roots.
    pub fn new() -> Self {
        static ROOTS: OnceLock<PackageRoots> = OnceLock::new();
        let roots = ROOTS.get_or_init(|| {
            let mut roots = PackageRoots::new();
            for package in PACKAGES {
                roots
                    .insert_library(package.id)
                    .expect("built-in library root");
                let directory = match package.id {
                    "@fret_ui/app" => "fret-ui-app",
                    "@fret_ui/game" => "fret-ui-game",
                    "@fret_ui/hud_recipes" => "recipes/hud",
                    "@fret_ui/icons" => "fret-ui-icons",
                    "@fret_ui/stories" => "stories",
                    "@fret_ui/studio" => "fret-ui-studio",
                    _ => continue,
                };
                roots
                    .set_package_directory(package.id, directory)
                    .expect("built-in package directory");
            }
            roots
        });
        Self { roots }
    }

    /// Returns the shared manifest for this crate version.
    pub fn manifest(&self) -> &'static AssetBundleManifest {
        static MANIFEST: OnceLock<AssetBundleManifest> = OnceLock::new();
        MANIFEST.get_or_init(|| AssetBundleManifest {
            schema_version: 1,
            bundle_id: env!("CARGO_PKG_NAME").into(),
            version: env!("CARGO_PKG_VERSION").into(),
            packages: PACKAGES.iter().map(EmbeddedPackage::manifest).collect(),
        })
    }

    /// Returns canonical catalog sources in URI order from `@fret_ui/stories/src/`.
    /// The package index and underscore-prefixed support modules are excluded.
    pub fn story_sources(&self) -> impl Iterator<Item = (AssetUri, &'static str)> + use<> {
        let roots = self.roots;
        PACKAGES
            .iter()
            .find(|package| package.id == "@fret_ui/stories")
            .into_iter()
            .flat_map(|package| package.assets)
            .filter_map(move |asset| {
                let relative = asset.uri.strip_prefix("@fret_ui/stories/src/")?;
                let name = relative.rsplit('/').next()?;
                if name == "index.fret" || !name.ends_with(".fret") || name.starts_with('_') {
                    return None;
                }
                let uri = roots.resolve(asset.uri).expect("embedded asset URI");
                let source = std::str::from_utf8(asset.bytes).expect("embedded blueprint is UTF-8");
                Some((uri, source))
            })
    }
}

impl Default for BuiltinAssetProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AssetProvider for BuiltinAssetProvider {
    fn package_roots(&self) -> &PackageRoots {
        self.roots
    }

    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        let Some(package) = PACKAGES
            .iter()
            .find(|package| Some(package.id) == directory.package_id())
        else {
            return AssetDiscovery::Absent;
        };
        let prefix = format!("{directory}/");
        let start = package
            .assets
            .partition_point(|asset| asset.uri < prefix.as_str());
        AssetDiscovery::Absent.with_entries(
            package.assets[start..]
                .iter()
                .map_while(|asset| asset.uri.strip_prefix(&prefix))
                .filter_map(|path| path.split('/').next())
                .map(str::to_owned),
        )
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        let uri = match self.package_roots().resolve(uri) {
            Ok(uri) => uri,
            Err(error) => return AssetStatus::Error(error.to_string().into()),
        };
        lookup(&uri).map_or(AssetStatus::NotFound, |asset| AssetStatus::Ready {
            bytes: AssetBytes::Static(asset.bytes),
            rev: asset.revision,
        })
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        let uri = self.package_roots().resolve(uri).ok()?;
        lookup(&uri).map(|asset| asset.revision)
    }
}

fn lookup(uri: &AssetUri) -> Option<&'static EmbeddedAsset> {
    let package_id = uri.package_id()?;
    let package = PACKAGES.iter().find(|package| package.id == package_id)?;
    let index = package
        .assets
        .binary_search_by_key(&uri.as_str(), |asset| asset.uri)
        .ok()?;
    Some(&package.assets[index])
}

struct EmbeddedAsset {
    uri: &'static str,
    kind: AssetKind,
    content_hash: &'static str,
    revision: u64,
    bytes: &'static [u8],
}

struct EmbeddedPackage {
    id: &'static str,
    required_kits: &'static [&'static str],
    host_cues: &'static [&'static str],
    assets: &'static [EmbeddedAsset],
}

impl EmbeddedPackage {
    fn manifest(&self) -> PackageManifest {
        let mut l10n_uris = Vec::new();
        let mut sprite_uris = Vec::new();
        let mut cue_uris = self.host_cues.to_vec();
        let assets = self
            .assets
            .iter()
            .map(|asset| {
                match asset.kind {
                    AssetKind::Localization => l10n_uris.push(asset.uri.into()),
                    AssetKind::Sprite | AssetKind::Atlas => sprite_uris.push(asset.uri.into()),
                    AssetKind::Cue => cue_uris.push(asset.uri),
                    _ => {}
                }
                AssetEntry {
                    uri: asset.uri.into(),
                    kind: asset.kind,
                    content_hash: asset.content_hash.into(),
                    revision: asset.revision,
                    byte_len: asset.bytes.len(),
                }
            })
            .collect();
        cue_uris.sort_unstable();
        cue_uris.dedup();
        PackageManifest {
            package_id: self.id.into(),
            assets,
            required_kits: self.required_kits.iter().map(|&name| name.into()).collect(),
            l10n_uris,
            sprite_uris,
            cue_uris: cue_uris.into_iter().map(Into::into).collect(),
        }
    }
}

static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/assets.bin"));

const fn asset_bytes(offset: usize, length: usize) -> &'static [u8] {
    PAYLOAD.split_at(offset).1.split_at(length).0
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));
