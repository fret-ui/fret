//! Hostless `fret.toml` / `fret.lock` manifest discovery (`E601`), path containment (`E604`),
//! three-role validation (`E507`), Cargo-style `[lints]` / `[workspace.lints]` resolution, and
//! manifest health linting (`docs/fret-pkg-abi-spec.md` §1).

use std::collections::{BTreeMap, BTreeSet};

use fret_loader::BundleRole;
use serde::Deserialize;

use crate::diagnostics::{
    CompilerDiagnostic, LintGroup, LintLevel, LintSetting, ResolvedLintConfig,
};

/// Exact required manifest filename (`E601_MANIFEST_CASE_MISMATCH` on case variants).
pub const MANIFEST_FILENAME: &str = "fret.toml";
/// Exact required lockfile filename (`E601_MANIFEST_CASE_MISMATCH` on case variants).
pub const LOCKFILE_FILENAME: &str = "fret.lock";

/// Hostless virtual filesystem seam for manifest discovery, source loading, and asset probing.
///
/// Paths use forward-slash relative or root-anchored strings (e.g. `""`, `"src/app.fret"`, `"pkg_a"`).
pub trait PackageFs {
    /// Lists exact on-disk entry names (basenames) directly inside `dir`, preserving exact case.
    fn list_dir(&self, dir: &str) -> Option<Vec<String>>;

    /// Lists a source directory for import suggestions when speculative reads are supported.
    /// Hosts that fetch on demand can return `None` to skip source discovery for diagnostics.
    fn list_import_dir(&self, dir: &str) -> Option<Vec<String>> {
        self.list_dir(dir)
    }

    /// Reads raw bytes of a file at `path`.
    fn read_bytes(&self, path: &str) -> Option<Vec<u8>>;

    /// Borrows a module when its storage outlives the read. Existing providers
    /// retain their owned reads, including any provider-specific UTF-8 handling.
    fn source_bytes(&self, path: &str) -> Option<std::borrow::Cow<'_, [u8]>> {
        self.read_bytes(path).map(std::borrow::Cow::Owned)
    }

    /// Optional shared UTF-8 module snapshot for the syntax tree. On a miss
    /// the linker reads source_bytes, retaining byte offsets for invalid UTF-8.
    fn shared_source(&self, _path: &str) -> Option<std::sync::Arc<str>> {
        None
    }

    /// Borrows manifest, localization and catalog text when possible.
    fn source_text(&self, path: &str) -> Option<std::borrow::Cow<'_, str>> {
        self.read_utf8(path).map(std::borrow::Cow::Owned)
    }

    /// Reports the verified, untrimmed pixel extent of a host-resolved atlas sprite.
    /// The compiler passes the normalized, package-rooted sub-URI and checks the extent
    /// against its texture admission limits. `None` selects compiler-side probing of a
    /// standalone image at the sub-URI or the atlas JSON at `*.atlas.json`.
    /// For `.fretpak` output, return `None` and supply a standalone encoded image
    /// at the sub-URI so the archive verifier can probe its payload.
    fn asset_image_extent(&self, _path: &str) -> Option<(u32, u32)> {
        None
    }

    /// Reads a UTF-8 file at `path`.
    fn read_utf8(&self, path: &str) -> Option<String> {
        String::from_utf8(self.read_bytes(path)?).ok()
    }

    /// Returns `true` if `path` traverses a symlink escaping the package root.
    fn is_symlink_escape(&self, _path: &str) -> bool {
        false
    }
}

/// Records normalized paths, including failed probes and directory listings.
/// Each compilation can own its recorder while borrowing the same provider.
#[derive(Debug)]
pub struct RecordingPackageFs<'a, Fs: PackageFs + ?Sized> {
    inner: &'a Fs,
    paths: std::cell::RefCell<BTreeSet<String>>,
}

impl<'a, Fs: PackageFs + ?Sized> RecordingPackageFs<'a, Fs> {
    /// Starts an empty read set.
    pub fn new(inner: &'a Fs) -> Self {
        Self {
            inner,
            paths: Default::default(),
        }
    }

    /// Takes the sorted read set. Relative and anchored roots are distinct.
    pub fn into_paths(self) -> BTreeSet<String> {
        self.paths.into_inner()
    }

    fn record(&self, path: &str) {
        let path = path.replace('\\', "/");
        let relative = path.trim_start_matches('/');
        let normalized =
            normalize_lexical_relative_path("", if relative.is_empty() { "." } else { relative })
                .map(|name| {
                    if path.starts_with('/') {
                        format!("/{name}")
                    } else {
                        name
                    }
                })
                .unwrap_or(path);
        self.paths.borrow_mut().insert(normalized);
    }
}

impl<Fs: PackageFs + ?Sized> PackageFs for RecordingPackageFs<'_, Fs> {
    fn list_dir(&self, path: &str) -> Option<Vec<String>> {
        self.record(path);
        self.inner.list_dir(path)
    }

    fn list_import_dir(&self, path: &str) -> Option<Vec<String>> {
        self.record(path);
        self.inner.list_import_dir(path)
    }

    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.record(path);
        self.inner.read_bytes(path)
    }

    fn source_bytes(&self, path: &str) -> Option<std::borrow::Cow<'_, [u8]>> {
        self.record(path);
        self.inner.source_bytes(path)
    }

    fn shared_source(&self, path: &str) -> Option<std::sync::Arc<str>> {
        self.record(path);
        self.inner.shared_source(path)
    }

    fn source_text(&self, path: &str) -> Option<std::borrow::Cow<'_, str>> {
        self.record(path);
        self.inner.source_text(path)
    }

    fn read_utf8(&self, path: &str) -> Option<String> {
        self.record(path);
        self.inner.read_utf8(path)
    }

    fn asset_image_extent(&self, path: &str) -> Option<(u32, u32)> {
        self.record(path);
        self.inner.asset_image_extent(path)
    }

    fn is_symlink_escape(&self, path: &str) -> bool {
        self.record(path);
        self.inner.is_symlink_escape(path)
    }
}

/// Deterministic in-memory `PackageFs` for hostless tests, LSP snapshots, and WASM builds.
#[derive(Debug, Default, Clone)]
pub struct MemoryPackageFs {
    files: BTreeMap<String, Vec<u8>>,
    image_extents: BTreeMap<String, (u32, u32)>,
    symlink_escapes: BTreeSet<String>,
}

impl MemoryPackageFs {
    /// Creates an empty in-memory package filesystem.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces a UTF-8 file at `path`.
    pub fn insert_text(&mut self, path: impl Into<String>, content: impl AsRef<str>) {
        self.insert_bytes(path, content.as_ref().as_bytes().to_vec());
    }

    /// Inserts or replaces raw bytes at `path`.
    pub fn insert_bytes(&mut self, path: impl Into<String>, bytes: Vec<u8>) {
        let norm = trim_slashes(&path.into());
        self.files.insert(norm, bytes);
    }

    /// Captures a host-resolved atlas sprite extent at a normalized, package-rooted path.
    pub fn insert_asset_image_extent(&mut self, path: impl Into<String>, extent: (u32, u32)) {
        self.image_extents
            .insert(trim_slashes(&path.into()), extent);
    }

    /// Marks `path` as a symlink escaping `PACKAGE_ROOT` (triggers `E604`).
    pub fn mark_symlink_escape(&mut self, path: impl Into<String>) {
        self.symlink_escapes.insert(trim_slashes(&path.into()));
    }
}

impl PackageFs for MemoryPackageFs {
    fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
        let prefix = trim_slashes(dir);
        let mut entries = BTreeSet::new();
        let mut dir_exists = prefix.is_empty();
        for key in self.files.keys() {
            if prefix.is_empty() {
                if let Some(first) = key.split('/').next()
                    && !first.is_empty()
                {
                    entries.insert(first.to_owned());
                }
            } else if let Some(rest) = key.strip_prefix(&format!("{prefix}/")) {
                dir_exists = true;
                if let Some(first) = rest.split('/').next()
                    && !first.is_empty()
                {
                    entries.insert(first.to_owned());
                }
            }
        }
        dir_exists.then(|| entries.into_iter().collect())
    }

    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.files.get(&trim_slashes(path)).cloned()
    }

    fn asset_image_extent(&self, path: &str) -> Option<(u32, u32)> {
        self.image_extents.get(&trim_slashes(path)).copied()
    }

    fn is_symlink_escape(&self, path: &str) -> bool {
        self.symlink_escapes.contains(&trim_slashes(path))
    }
}

fn trim_slashes(path: &str) -> String {
    path.trim_matches('/').to_owned()
}

fn parent_dir(dir: &str) -> Option<&str> {
    let trimmed = dir.trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rsplit_once('/') {
        Some((parent, _)) => Some(parent),
        None => Some(""),
    }
}

fn join_path(base: &str, name: &str) -> String {
    let base = base.trim_matches('/');
    let name = name.trim_matches('/');
    if base.is_empty() {
        name.to_owned()
    } else if name.is_empty() {
        base.to_owned()
    } else {
        format!("{base}/{name}")
    }
}

pub(crate) fn valid_path(path: &str) -> bool {
    !path.contains(['\\', ':']) && !path.chars().any(char::is_control)
}

/// Lexically normalizes a forward-slash relative path within a root, returning `None` if empty,
/// absolute, containing backslashes, or escaping above the root via `..`.
pub(crate) fn normalize_lexical_relative_path(rel_dir: &str, candidate: &str) -> Option<String> {
    if candidate.is_empty() || candidate.starts_with('/') || candidate.contains('\\') {
        return None;
    }
    let mut stack: Vec<&str> = Vec::new();
    for seg in rel_dir.split('/').filter(|s| !s.is_empty() && *s != ".") {
        stack.push(seg);
    }
    for seg in candidate.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop()?;
            }
            part => stack.push(part),
        }
    }
    Some(stack.join("/"))
}

/// Normalizes a relative path inside `root` (`E604_PATH_TRAVERSAL_FORBIDDEN` if it escapes `root` or crosses a symlink).
pub fn normalize_contained_path(
    fs: &dyn PackageFs,
    root: &str,
    rel_dir: &str,
    candidate: &str,
) -> Result<String, CompilerDiagnostic> {
    if candidate.is_empty() || candidate.starts_with('/') || candidate.contains('\\') {
        return Err(CompilerDiagnostic::error(
            "E604",
            candidate,
            None,
            "path must be relative and use forward slashes inside package root",
        ));
    }
    let Some(rel_norm) = normalize_lexical_relative_path(rel_dir, candidate) else {
        return Err(CompilerDiagnostic::error(
            "E604",
            candidate,
            None,
            "relative path escapes package root boundary",
        ));
    };
    let full = join_path(root, &rel_norm);
    if fs.is_symlink_escape(&full) {
        return Err(CompilerDiagnostic::error(
            "E604",
            candidate,
            None,
            "path crosses a symlink escaping package root boundary",
        ));
    }
    Ok(rel_norm)
}

/// Upward discovery of exact lowercase `fret.toml` (and case check for `fret.lock`).
pub fn discover_package_root(
    fs: &dyn PackageFs,
    start_dir: &str,
) -> Result<String, CompilerDiagnostic> {
    let mut current = Some(trim_slashes(start_dir));
    while let Some(dir) = current {
        if let Some(entries) = fs.list_dir(&dir) {
            let mut exact_manifest = false;
            for entry in &entries {
                if entry == MANIFEST_FILENAME {
                    exact_manifest = true;
                } else if entry.eq_ignore_ascii_case(MANIFEST_FILENAME) {
                    return Err(CompilerDiagnostic::error(
                        "E601",
                        join_path(&dir, entry),
                        None,
                        format!(
                            "manifest filename must be exact lowercase `{MANIFEST_FILENAME}`, found `{entry}`"
                        ),
                    ));
                } else if entry != LOCKFILE_FILENAME
                    && entry.eq_ignore_ascii_case(LOCKFILE_FILENAME)
                {
                    return Err(CompilerDiagnostic::error(
                        "E601",
                        join_path(&dir, entry),
                        None,
                        format!(
                            "lockfile filename must be exact lowercase `{LOCKFILE_FILENAME}`, found `{entry}`"
                        ),
                    ));
                }
            }
            if exact_manifest {
                return Ok(dir);
            }
        }
        current = parent_dir(&dir).map(str::to_owned);
    }
    Err(CompilerDiagnostic::error(
        "E601",
        start_dir,
        None,
        "could not locate exact lowercase `fret.toml` in current or ancestor directories",
    ))
}

/// Three package roles defined in `docs/fret-pkg-abi-spec.md` §1.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageRole {
    /// Reusable component/token library (no runtime bundle emission).
    Library,
    /// Host-bound application emitting `app.fretb`.
    App,
    /// Third-party skin/theme override bundle emitting `mod.fretb` / `.fretpak`.
    Mod,
}

impl PackageRole {
    /// Converts `App`/`Mod` to the binary container `BundleRole` (`Library` returns `None`).
    pub const fn bundle_role(self) -> Option<BundleRole> {
        match self {
            Self::Library => None,
            Self::App => Some(BundleRole::App),
            Self::Mod => Some(BundleRole::Mod),
        }
    }
}

/// Binary SemVer tuple `[major, minor, patch]` encoded in `0x01 StaticAdmission`.
pub type SemVer = [u16; 3];

/// Half-open SemVer range `[min, max_excl)` parsed from `[mod] target_version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemVerRange {
    /// Inclusive lower bound.
    pub min: SemVer,
    /// Exclusive upper bound (`min < max_excl`).
    pub max_excl: SemVer,
}

/// Parses `"major.minor.patch"` or `"major.minor"` into `[u16; 3]`.
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u16>().ok()?;
    let minor = parts.next()?.parse::<u16>().ok()?;
    let patch = match parts.next() {
        Some(s) => s.parse::<u16>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some([major, minor, patch])
}

/// Parses `[mod] target_version` syntax such as `">=1.0, <2.0"` into a binary half-open range.
pub fn parse_target_version_range(raw: &str) -> Option<SemVerRange> {
    let mut min: Option<SemVer> = None;
    let mut max_excl: Option<SemVer> = None;
    for clause in raw.split(',') {
        let c = clause.trim();
        if let Some(rest) = c.strip_prefix(">=") {
            min = Some(parse_semver(rest)?);
        } else {
            let rest = c.strip_prefix('<')?;
            if rest.starts_with('=') {
                return None;
            }
            max_excl = Some(parse_semver(rest)?);
        }
    }
    let min = min?;
    let max_excl = max_excl?;
    (min < max_excl).then_some(SemVerRange { min, max_excl })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    package: Option<RawPackage>,
    workspace: Option<RawWorkspace>,
    #[serde(rename = "mod")]
    mod_section: Option<RawModSection>,
    #[serde(default)]
    dependencies: BTreeMap<String, RawDependency>,
    #[serde(default)]
    exports: BTreeMap<String, String>,
    #[serde(default)]
    fonts: RawFonts,
    #[serde(default)]
    assets: RawAssets,
    i18n: Option<RawI18n>,
    controls: Option<RawControls>,
    lints: Option<RawLints>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPackage {
    name: String,
    version: String,
    role: PackageRole,
    fret: Option<String>,
    entry: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkspace {
    #[serde(default)]
    members: Vec<String>,
    #[serde(default)]
    dependencies: BTreeMap<String, RawDependency>,
    #[serde(default)]
    lints: BTreeMap<String, RawLintEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModSection {
    target: String,
    target_version: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDependencyTable {
    version: Option<String>,
    path: Option<String>,
    workspace: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawDependency {
    Version(String),
    Table(RawDependencyTable),
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFonts {
    #[serde(default)]
    families: BTreeMap<String, RawFontFamily>,
    #[serde(default)]
    lang_overrides: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFontFileTable {
    path: String,
    #[serde(default)]
    face_index: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawFontFile {
    Path(String),
    Detailed(RawFontFileTable),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFontFamily {
    #[serde(default)]
    files: Vec<RawFontFile>,
    #[serde(default)]
    fallback: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAssets {
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    cursors: BTreeMap<String, RawCursorAsset>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCursorAsset {
    file: String,
    hotspot: [u32; 2],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawI18n {
    canonical: String,
    #[serde(default)]
    locales: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawControls {
    catalog: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkspaceLints {
    workspace: bool,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawLints {
    Workspace(RawWorkspaceLints),
    Entries(BTreeMap<String, RawLintEntry>),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDetailedLint {
    level: LintLevel,
    #[serde(default)]
    priority: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawLintEntry {
    Level(LintLevel),
    Detailed(RawDetailedLint),
}

impl RawLintEntry {
    fn to_setting(&self) -> LintSetting {
        match self {
            Self::Level(level) => LintSetting {
                level: *level,
                priority: 0,
            },
            Self::Detailed(d) => LintSetting {
                level: d.level,
                priority: d.priority,
            },
        }
    }
}

// Parse once per clause using the same grammar for admission and matching.
// A wildcard is equality on the specified prefix (zero components for `*`).
pub(crate) fn parse_version_clause(clause: &str) -> Option<(&str, SemVer, usize)> {
    let clause = clause.trim();
    if clause == "*" {
        return Some(("=", [0; 3], 0));
    }
    let end = clause.find(|ch: char| !matches!(ch, '<' | '>' | '=' | '^' | '~'))?;
    let (op, spelling) = clause.split_at(end);
    if !matches!(op, "" | "=" | "<" | ">" | "<=" | ">=" | "^" | "~") {
        return None;
    }
    let spelling = spelling.trim();
    let prefix = spelling
        .strip_suffix(".*")
        .or_else(|| spelling.strip_suffix(".x"));
    let value = prefix.unwrap_or(spelling);
    let components = value.split('.').count();
    let base = if components == 1 {
        [value.parse().ok()?, 0, 0]
    } else {
        parse_semver(value)?
    };
    if prefix.is_some() {
        return (matches!(op, "" | "=") && components < 3).then_some(("=", base, components));
    }
    Some((op, base, components))
}

/// Validated dependency entry from `[dependencies]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencySpec {
    pub(crate) version: Option<String>,
    pub(crate) path: Option<String>,
    pub(crate) workspace: bool,
}

impl DependencySpec {
    /// Creates a version requirement, returning `None` for unsupported SemVer syntax.
    pub fn from_version(version: impl Into<String>) -> Option<Self> {
        Self::checked(Some(version.into()), None, false).ok()
    }

    /// Creates a relative dependency path. Resolution checks containment and
    /// symlinks against the supplied workspace or package filesystem.
    pub fn from_path(path: impl Into<String>) -> Option<Self> {
        Self::checked(None, Some(path.into()), false).ok()
    }

    /// Inherits the named dependency from the enclosing workspace.
    pub const fn from_workspace() -> Self {
        Self {
            version: None,
            path: None,
            workspace: true,
        }
    }

    /// Sets a version constraint on a direct dependency. Returns `None` for an
    /// inherited dependency or a malformed requirement.
    pub fn with_version(self, version: impl Into<String>) -> Option<Self> {
        Self::checked(Some(version.into()), self.path, self.workspace).ok()
    }

    fn checked(
        version: Option<String>,
        path: Option<String>,
        workspace: bool,
    ) -> Result<Self, (&'static str, &'static str)> {
        if workspace {
            return (version.is_none() && path.is_none())
                .then_some(Self::from_workspace())
                .ok_or((
                    "E608",
                    "workspace inheritance cannot override version or path",
                ));
        }
        if version.is_none() && path.is_none() {
            return Err(("E608", "expected a version, path or workspace inheritance"));
        }
        if version.as_deref().is_some_and(|v| {
            v.split(',')
                .any(|clause| parse_version_clause(clause).is_none())
        }) {
            return Err(("E609", "invalid dependency version requirement"));
        }
        if path
            .as_deref()
            .is_some_and(|p| p.trim().is_empty() || p.starts_with('/') || !valid_path(p))
        {
            return Err(("E604", "invalid relative dependency path"));
        }
        Ok(Self {
            version,
            path,
            workspace,
        })
    }

    /// Optional SemVer requirement string.
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// Optional workspace/package-relative path.
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// Whether inherited from `[workspace.dependencies]`.
    pub const fn workspace(&self) -> bool {
        self.workspace
    }
}

/// One validated font file entry in `[fonts.families]`, atomically pairing path and face index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FontFileSpec {
    /// Contained font file path inside package root.
    pub path: String,
    /// Zero-based face index inside a `.ttc`/`.otc` collection (`0` for standalone fonts).
    pub face_index: u32,
}

impl FontFileSpec {
    /// Creates a font file entry targeting `face_index` within `path`.
    pub fn new(path: impl Into<String>, face_index: u32) -> Self {
        Self {
            path: path.into(),
            face_index,
        }
    }
}

/// Validated `[fonts.families]` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontFamilySpec {
    entries: Vec<FontFileSpec>,
    fallback: Vec<String>,
}

impl FontFamilySpec {
    /// Creates a validated font family specification from paired font file entries and fallbacks.
    pub fn new(entries: Vec<FontFileSpec>, fallback: Vec<String>) -> Self {
        Self { entries, fallback }
    }

    /// Paired `(path, face_index)` font file entries in declaration order.
    pub fn entries(&self) -> &[FontFileSpec] {
        &self.entries
    }

    /// Iterates `(path, face_index)` pairs in declaration order.
    pub fn file_entries(&self) -> impl Iterator<Item = (&str, u32)> {
        self.entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry.face_index))
    }

    /// Iterates contained font file paths in declaration order.
    pub fn file_paths(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.path.as_str())
    }

    /// Returns `true` if any entry references `path`.
    pub fn contains_file(&self, path: &str) -> bool {
        self.entries.iter().any(|entry| entry.path == path)
    }

    /// Ordered fallback logical family names.
    pub fn fallback(&self) -> &[String] {
        &self.fallback
    }
}

/// Validated `[assets.cursors.<name>]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorAssetSpec {
    pub(crate) file: String,
    pub(crate) hotspot: [u32; 2],
}

impl CursorAssetSpec {
    /// Contained cursor image path inside package root.
    pub fn file(&self) -> &str {
        &self.file
    }

    /// `[x, y]` cursor hotspot in logical pixels.
    pub const fn hotspot(&self) -> [u32; 2] {
        self.hotspot
    }
}

/// Validated `[i18n]` contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct I18nSpec {
    pub(crate) canonical: String,
    pub(crate) locales: Vec<String>,
}

impl I18nSpec {
    /// Contained canonical `.ftl` file path.
    pub fn canonical(&self) -> &str {
        &self.canonical
    }

    /// Declared BCP-47 locale tags.
    pub fn locales(&self) -> &[String] {
        &self.locales
    }
}

/// Validated `[controls]` custom-control catalog contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlsSpec {
    pub(crate) catalog: String,
}

impl ControlsSpec {
    /// Contained custom-control catalog path inside package root.
    pub fn catalog(&self) -> &str {
        &self.catalog
    }
}

/// Validated `[mod]` section (required iff `role == PackageRole::Mod`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModTargetSpec {
    pub(crate) target: String,
    pub(crate) target_version: SemVerRange,
}

impl ModTargetSpec {
    /// Target host application package ID (hashed into `TargetPkgIdHash`).
    pub fn target(&self) -> &str {
        &self.target
    }

    /// Parsed binary SemVer half-open range `[min, max_excl)`.
    pub const fn target_version(&self) -> SemVerRange {
        self.target_version
    }
}

/// Validated `[workspace]` section (optional).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkspaceManifest {
    /// Member package directory paths.
    pub members: Vec<String>,
    /// Workspace-shared dependencies.
    pub dependencies: BTreeMap<String, DependencySpec>,
    /// Workspace-shared `[workspace.lints]` configuration.
    pub lints: ResolvedLintConfig,
}

/// Validated `@fret(1)` `fret.toml` package manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageManifest {
    pub(crate) name: String,
    pub(crate) version: SemVer,
    pub(crate) role: PackageRole,
    pub(crate) fret_req: Option<String>,
    pub(crate) entry: Option<String>,
    pub(crate) mod_target: Option<ModTargetSpec>,
    pub(crate) dependencies: BTreeMap<String, DependencySpec>,
    pub(crate) exports: BTreeMap<String, String>,
    pub(crate) font_families: BTreeMap<String, FontFamilySpec>,
    pub(crate) font_lang_overrides: BTreeMap<String, Vec<String>>,
    pub(crate) asset_includes: Vec<String>,
    pub(crate) cursors: BTreeMap<String, CursorAssetSpec>,
    pub(crate) i18n: Option<I18nSpec>,
    pub(crate) controls: Option<ControlsSpec>,
    pub(crate) lints: ResolvedLintConfig,
}

impl PackageManifest {
    /// Package name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Parsed SemVer `[major, minor, patch]`.
    pub const fn version(&self) -> SemVer {
        self.version
    }

    /// Package role (`library`, `app`, `mod`).
    pub const fn role(&self) -> PackageRole {
        self.role
    }

    /// Optional `fret` compiler version requirement.
    pub fn fret_req(&self) -> Option<&str> {
        self.fret_req.as_deref()
    }

    /// Contained entry `.fret` path (required for `app` and `mod`).
    pub fn entry(&self) -> Option<&str> {
        self.entry.as_deref()
    }

    /// Mod target specification (present iff `role == PackageRole::Mod`).
    pub const fn mod_target(&self) -> Option<&ModTargetSpec> {
        self.mod_target.as_ref()
    }

    /// Declared dependencies.
    pub const fn dependencies(&self) -> &BTreeMap<String, DependencySpec> {
        &self.dependencies
    }

    /// Explicit public subpath facade (`"."`, `"./types"`, ... -> contained module path).
    pub const fn exports(&self) -> &BTreeMap<String, String> {
        &self.exports
    }

    /// Registered logical font families (`E605`).
    pub const fn font_families(&self) -> &BTreeMap<String, FontFamilySpec> {
        &self.font_families
    }

    /// BCP-47 language font overrides.
    pub const fn font_lang_overrides(&self) -> &BTreeMap<String, Vec<String>> {
        &self.font_lang_overrides
    }

    /// Asset include globs.
    pub fn asset_includes(&self) -> &[String] {
        &self.asset_includes
    }

    /// Custom cursor definitions.
    pub const fn cursors(&self) -> &BTreeMap<String, CursorAssetSpec> {
        &self.cursors
    }

    /// Optional `[i18n]` specification.
    pub const fn i18n(&self) -> Option<&I18nSpec> {
        self.i18n.as_ref()
    }

    /// Optional `[controls]` custom-control catalog specification.
    pub const fn controls(&self) -> Option<&ControlsSpec> {
        self.controls.as_ref()
    }

    /// Resolved lint configuration (incorporating `[workspace.lints]` when `workspace = true`).
    pub const fn lints(&self) -> &ResolvedLintConfig {
        &self.lints
    }
}

fn dependencies(
    entries: BTreeMap<String, RawDependency>,
    manifest: &str,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> BTreeMap<String, DependencySpec> {
    entries
        .into_iter()
        .filter_map(|(name, raw)| {
            let result = match raw {
                RawDependency::Version(version) => {
                    DependencySpec::checked(Some(version), None, false)
                }
                RawDependency::Table(t) => {
                    DependencySpec::checked(t.version, t.path, t.workspace.unwrap_or(false))
                }
            };
            match result {
                Ok(spec) => Some((name, spec)),
                Err((code, message)) => {
                    diagnostics.push(CompilerDiagnostic::error(
                        code,
                        manifest,
                        None,
                        format!("dependency `{name}`: {message}"),
                    ));
                    None
                }
            }
        })
        .collect()
}

type LintEntries = Vec<(String, LintSetting)>;

fn lint_entries(entries: BTreeMap<String, RawLintEntry>) -> LintEntries {
    let mut settings: Vec<_> = entries
        .into_iter()
        .map(|(key, raw)| (key, raw.to_setting()))
        .collect();
    settings.sort_by_key(|(key, setting)| {
        let group = LintGroup::from_name(key).is_some();
        // Check every exception to a forbidden group, even a lower-priority one.
        (
            !(group && setting.level == LintLevel::Forbid),
            setting.priority,
            !group,
        )
    });
    settings
}

// Keep authored settings, including meta-lints, so a later request can replay
// their diagnostics at its own levels without reading the filesystem again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ManifestLints {
    workspace: Option<(String, LintEntries)>,
    inherited: ResolvedLintConfig,
    package: Option<LintEntries>,
}

impl ManifestLints {
    fn workspace_config(
        &self,
        options: &crate::CompileOptions,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> ResolvedLintConfig {
        let mut config = ResolvedLintConfig::default();
        if let Some((path, entries)) = &self.workspace {
            diagnostics.extend(
                config.configure(
                    entries
                        .iter()
                        .map(|(key, setting)| (key.as_str(), *setting)),
                    options.lint_overrides(),
                    path,
                    true,
                ),
            );
        }
        config
    }

    fn package_config(
        &self,
        path: &str,
        options: &crate::CompileOptions,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> ResolvedLintConfig {
        if self.package.is_none()
            && let crate::LintOptions::StandalonePolicy(policy) = &options.lints
        {
            return policy.clone();
        }
        let mut config = self.inherited.clone();
        let entries = self.package.as_deref().unwrap_or_default();
        diagnostics.extend(
            config.configure(
                entries
                    .iter()
                    .map(|(key, setting)| (key.as_str(), *setting)),
                options.lint_overrides(),
                path,
                false,
            ),
        );
        config
    }

    pub(crate) fn resolve(
        &self,
        path: &str,
        options: &crate::CompileOptions,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> ResolvedLintConfig {
        self.workspace_config(options, diagnostics);
        // Discovery stops at an invalid ancestor before the member is read.
        if self
            .workspace
            .as_ref()
            .is_some_and(|(ancestor, _)| ancestor != path)
            && diagnostics
                .iter()
                .any(|d| d.severity == crate::Severity::Error)
        {
            return ResolvedLintConfig::default();
        }
        self.package_config(path, options, diagnostics)
    }

    fn workspace(
        &mut self,
        ws: RawWorkspace,
        path: &str,
        options: &crate::CompileOptions,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> WorkspaceManifest {
        self.workspace = Some((path.to_owned(), lint_entries(ws.lints)));
        WorkspaceManifest {
            members: ws.members,
            dependencies: dependencies(ws.dependencies, path, diagnostics),
            lints: self.workspace_config(options, diagnostics),
        }
    }

    pub(crate) fn discover_workspace(
        &mut self,
        source: &str,
        path: &str,
        options: &crate::CompileOptions,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> Option<WorkspaceManifest> {
        #[derive(Deserialize)]
        struct WorkspaceOnly {
            workspace: Option<RawWorkspace>,
        }
        match toml::from_str::<WorkspaceOnly>(source) {
            Ok(raw) => raw
                .workspace
                .map(|ws| self.workspace(ws, path, options, diagnostics)),
            Err(err) => {
                diagnostics.push(CompilerDiagnostic::error(
                    "E608",
                    path,
                    None,
                    format!("invalid fret.toml syntax: {err}"),
                ));
                None
            }
        }
    }
}

/// Parses and validates a `fret.toml` string inside `package_root`, optionally inheriting `workspace_lints`.
pub fn parse_manifest(
    fs: &dyn PackageFs,
    package_root: &str,
    toml_source: &str,
    workspace: Option<&WorkspaceManifest>,
) -> (
    Option<PackageManifest>,
    Option<WorkspaceManifest>,
    Vec<CompilerDiagnostic>,
) {
    parse_manifest_with_options(
        fs,
        package_root,
        toml_source,
        workspace,
        &crate::CompileOptions::default(),
    )
}

/// Parses a selected manifest with explicit lint policy. Dependency manifests use defaults.
pub fn parse_manifest_with_options(
    fs: &dyn PackageFs,
    package_root: &str,
    toml_source: &str,
    workspace: Option<&WorkspaceManifest>,
    options: &crate::CompileOptions,
) -> (
    Option<PackageManifest>,
    Option<WorkspaceManifest>,
    Vec<CompilerDiagnostic>,
) {
    parse_manifest_tracked(
        fs,
        package_root,
        toml_source,
        workspace,
        options,
        &mut ManifestLints::default(),
    )
}

pub(crate) fn parse_manifest_tracked(
    fs: &dyn PackageFs,
    package_root: &str,
    toml_source: &str,
    workspace: Option<&WorkspaceManifest>,
    options: &crate::CompileOptions,
    inputs: &mut ManifestLints,
) -> (
    Option<PackageManifest>,
    Option<WorkspaceManifest>,
    Vec<CompilerDiagnostic>,
) {
    let manifest_path = join_path(package_root, MANIFEST_FILENAME);
    let mut diagnostics = Vec::new();
    let raw: RawManifest = match toml::from_str(toml_source) {
        Ok(m) => m,
        Err(err) => {
            diagnostics.push(CompilerDiagnostic::error(
                "E608",
                &manifest_path,
                None,
                format!("invalid fret.toml syntax: {err}"),
            ));
            return (None, None, diagnostics);
        }
    };

    let parsed_ws = raw
        .workspace
        .map(|ws| inputs.workspace(ws, &manifest_path, options, &mut diagnostics));

    let Some(pkg) = raw.package else {
        return (None, parsed_ws, diagnostics);
    };

    let Some(version) = parse_semver(&pkg.version) else {
        diagnostics.push(CompilerDiagnostic::error(
            "E608",
            &manifest_path,
            None,
            format!("invalid [package] version `{}`", pkg.version),
        ));
        return (None, parsed_ws, diagnostics);
    };

    let entry = match pkg.entry {
        Some(e) => match normalize_contained_path(fs, package_root, "", &e) {
            Ok(norm) => Some(norm),
            Err(diag) => {
                diagnostics.push(diag);
                None
            }
        },
        None => {
            if matches!(pkg.role, PackageRole::App | PackageRole::Mod) {
                diagnostics.push(CompilerDiagnostic::error(
                    "E608",
                    &manifest_path,
                    None,
                    "role `app` and `mod` packages must specify `[package] entry`",
                ));
            }
            None
        }
    };

    let mod_target = match (pkg.role, raw.mod_section) {
        (PackageRole::Mod, Some(m)) => match parse_target_version_range(&m.target_version) {
            Some(range) => Some(ModTargetSpec {
                target: m.target,
                target_version: range,
            }),
            None => {
                diagnostics.push(CompilerDiagnostic::error(
                    "E609",
                    &manifest_path,
                    None,
                    format!(
                        "invalid [mod] target_version `{}`; expected half-open range like `>=1.0, <2.0`",
                        m.target_version
                    ),
                ));
                None
            }
        },
        (PackageRole::Mod, None) => {
            diagnostics.push(CompilerDiagnostic::error(
                "E507",
                &manifest_path,
                None,
                "role `mod` packages require a `[mod]` section with `target` and `target_version`",
            ));
            None
        }
        (PackageRole::App | PackageRole::Library, Some(_)) => {
            diagnostics.push(CompilerDiagnostic::error(
                "E507",
                &manifest_path,
                None,
                "only `role = \"mod\"` packages may declare a `[mod]` section",
            ));
            None
        }
        (PackageRole::App | PackageRole::Library, None) => None,
    };

    let mut exports = BTreeMap::new();
    for (subpath, target) in raw.exports {
        if subpath != "." && !subpath.starts_with("./") {
            diagnostics.push(CompilerDiagnostic::error(
                "E603",
                &manifest_path,
                None,
                format!("export subpath `{subpath}` must be `.` or start with `./`"),
            ));
            continue;
        }
        match normalize_contained_path(fs, package_root, "", &target) {
            Ok(norm) => {
                exports.insert(subpath, norm);
            }
            Err(diag) => diagnostics.push(diag),
        }
    }

    let mut font_families = BTreeMap::new();
    for (family, spec) in raw.fonts.families {
        let mut entries = Vec::new();
        for f in spec.files {
            let (raw_path, face_index) = match f {
                RawFontFile::Path(path) => (path, 0),
                RawFontFile::Detailed(entry) => (entry.path, entry.face_index),
            };
            match normalize_contained_path(fs, package_root, "", &raw_path) {
                Ok(norm) => entries.push(FontFileSpec::new(norm, face_index)),
                Err(diag) => diagnostics.push(diag),
            }
        }
        font_families.insert(family, FontFamilySpec::new(entries, spec.fallback));
    }

    let mut cursors = BTreeMap::new();
    for (name, c) in raw.assets.cursors {
        match normalize_contained_path(fs, package_root, "", &c.file) {
            Ok(norm) => {
                cursors.insert(
                    name,
                    CursorAssetSpec {
                        file: norm,
                        hotspot: c.hotspot,
                    },
                );
            }
            Err(diag) => diagnostics.push(diag),
        }
    }

    let i18n =
        raw.i18n.and_then(
            |i| match normalize_contained_path(fs, package_root, "", &i.canonical) {
                Ok(canonical) => Some(I18nSpec {
                    canonical,
                    locales: i.locales,
                }),
                Err(diag) => {
                    diagnostics.push(diag);
                    None
                }
            },
        );

    let controls = raw.controls.and_then(|c| {
        if c.catalog
            .contains(['\\', ':', '*', '?', '[', ']', '{', '}'])
            || c.catalog
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            diagnostics.push(CompilerDiagnostic::error(
                "E604",
                &manifest_path,
                None,
                format!(
                    "catalog `{}` must be a literal relative path inside package root",
                    c.catalog
                ),
            ));
            return None;
        }
        match normalize_contained_path(fs, package_root, "", &c.catalog) {
            Ok(catalog) => Some(ControlsSpec { catalog }),
            Err(diag) => {
                diagnostics.push(diag);
                None
            }
        }
    });

    let active_ws = workspace.or(parsed_ws.as_ref());
    inputs.package = match raw.lints {
        None => None,
        Some(RawLints::Entries(entries)) => Some(lint_entries(entries)),
        Some(RawLints::Workspace(setting)) => {
            if setting.workspace {
                if let Some(ws) = active_ws {
                    inputs.inherited = ws.lints.clone();
                } else {
                    diagnostics.push(CompilerDiagnostic::error(
                        "E608",
                        &manifest_path,
                        None,
                        "`[lints] workspace = true` requires an enclosing `[workspace.lints]`",
                    ));
                }
            }
            Some(Vec::new())
        }
    };
    let lints = inputs.package_config(&manifest_path, options, &mut diagnostics);

    let dependencies = dependencies(raw.dependencies, &manifest_path, &mut diagnostics);

    let manifest = PackageManifest {
        name: pkg.name,
        version,
        role: pkg.role,
        fret_req: pkg.fret,
        entry,
        mod_target,
        dependencies,
        exports,
        font_families,
        font_lang_overrides: raw.fonts.lang_overrides,
        asset_includes: raw.assets.include,
        cursors,
        i18n,
        controls,
        lints,
    };

    (Some(manifest), parsed_ws, diagnostics)
}

/// Usage summary collected by the semantic linker to drive Cargo-grade manifest health lints.
#[derive(Debug, Default, Clone)]
#[non_exhaustive]
pub struct ManifestUsageReport {
    /// Package dependency names actually imported in source modules.
    pub used_dependencies: BTreeSet<String>,
    /// Logical font family names referenced in tokens/themes/components.
    pub used_font_families: BTreeSet<String>,
    /// Asset globs or paths matched by at least one referenced asset.
    pub used_asset_globs: BTreeSet<String>,
    /// Localization message keys referenced by `t(...)`.
    pub used_i18n_keys: BTreeSet<String>,
    /// All message keys defined in the canonical `.ftl` file.
    pub declared_i18n_keys: BTreeSet<String>,
}

/// Runs Cargo-grade manifest hygiene lints against a validated `PackageManifest`.
pub fn lint_manifest(
    manifest: &PackageManifest,
    usage: &ManifestUsageReport,
    manifest_path: &str,
) -> Vec<CompilerDiagnostic> {
    let mut out = Vec::new();
    let cfg = &manifest.lints;

    for dep in manifest.dependencies.keys() {
        if !usage.used_dependencies.contains(dep)
            && let Some(d) = CompilerDiagnostic::from_lint(
                cfg,
                "unused_dependency",
                manifest_path,
                None,
                format!("dependency `{dep}` declared in [dependencies] is never imported"),
            )
        {
            out.push(d);
        }
    }

    for (family, spec) in &manifest.font_families {
        if !usage.used_font_families.contains(family)
            && let Some(d) = CompilerDiagnostic::from_lint(
                cfg,
                "unused_font_family",
                manifest_path,
                None,
                format!("font family `{family}` declared in [fonts.families] is never referenced"),
            )
        {
            out.push(d);
        }
        if spec.fallback().is_empty()
            && let Some(d) = CompilerDiagnostic::from_lint(
                cfg,
                "missing_font_fallback",
                manifest_path,
                None,
                format!("font family `{family}` omits a fallback chain"),
            )
        {
            out.push(d);
        }
    }

    for glob in &manifest.asset_includes {
        if !usage.used_asset_globs.contains(glob)
            && let Some(d) = CompilerDiagnostic::from_lint(
                cfg,
                "unused_asset_glob",
                manifest_path,
                None,
                format!("asset glob `{glob}` in [assets].include has no referenced assets"),
            )
        {
            out.push(d);
        }
    }

    for key in &usage.declared_i18n_keys {
        if !usage.used_i18n_keys.contains(key)
            && let Some(d) = CompilerDiagnostic::from_lint(
                cfg,
                "unused_i18n_key",
                manifest_path,
                None,
                format!("i18n message key `{key}` in canonical .ftl is never referenced"),
            )
        {
            out.push(d);
        }
    }

    if let Some(i18n) = &manifest.i18n {
        for locale in &i18n.locales {
            let needs_override = locale.starts_with("ja")
                || locale.starts_with("zh-Hant")
                || locale.starts_with("zh-TW")
                || locale.starts_with("zh-HK");
            if needs_override {
                let prefix = locale.split('-').next().unwrap_or(locale.as_str());
                let covered = manifest.font_lang_overrides.contains_key(locale)
                    || manifest.font_lang_overrides.contains_key(prefix);
                if !covered
                    && let Some(d) = CompilerDiagnostic::from_lint(
                        cfg,
                        "missing_locale_font_override",
                        manifest_path,
                        None,
                        format!(
                            "locale `{locale}` in [i18n].locales lacks a matching [fonts.lang_overrides] entry"
                        ),
                    )
                {
                    out.push(d);
                }
            }
        }
    }

    if let Some(m) = &manifest.mod_target {
        let min_major = m.target_version.min[0];
        let max_major = m.target_version.max_excl[0];
        let spans_multiple_majors = max_major > min_major.saturating_add(1)
            || (max_major == min_major.saturating_add(1)
                && (m.target_version.max_excl[1] > 0 || m.target_version.max_excl[2] > 0));
        if spans_multiple_majors
            && let Some(d) = CompilerDiagnostic::from_lint(
                cfg,
                "overbroad_mod_target_version",
                manifest_path,
                None,
                format!(
                    "[mod] target_version spans multiple major versions ({:?}..{:?})",
                    m.target_version.min, m.target_version.max_excl
                ),
            )
        {
            out.push(d);
        }
    }

    out
}

/// Checks `[workspace.dependencies]` for dependencies unused by any workspace member.
pub fn lint_workspace_unused_dependencies(
    workspace: &WorkspaceManifest,
    used_by_members: &BTreeSet<String>,
    manifest_path: &str,
) -> Vec<CompilerDiagnostic> {
    let mut out = Vec::new();
    for dep in workspace.dependencies.keys() {
        if !used_by_members.contains(dep)
            && let Some(d) = CompilerDiagnostic::from_lint(
                &workspace.lints,
                "unused_workspace_dependency",
                manifest_path,
                None,
                format!("workspace dependency `{dep}` is not used by any member package"),
            )
        {
            out.push(d);
        }
    }
    out
}
