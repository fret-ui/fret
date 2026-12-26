//! Hostless, WASM-compatible, content-addressed compilation cache for `@fret(1)` modules and
//! verified library packages.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fmt,
    sync::{Arc, Mutex, OnceLock},
};

use fret_loader::blake3::{Blake3Hasher, blake3_hash};
use fret_syntax::ast::AstNode;

use crate::{
    BUILTIN_LINT_RULES, CompilerDiagnostic, ModuleSyntaxDiagnostic, PackageRole,
    catalog::PackageCatalogs, linker::LinkedProgram,
};

const MAX_PARSED_MODULES: usize = 2048;
const MAX_VERIFIED_LIBRARIES: usize = 256;

/// Observable hit/miss counters for [`CompiledPackageCache`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CacheStats {
    /// Source modules served from the BLAKE3-indexed CST parse cache.
    pub parse_hits: u64,
    /// Source modules parsed cold and inserted into the CST cache.
    pub parse_misses: u64,
    /// Verified dependency library packages reused during App compilation.
    pub library_hits: u64,
    /// Dependency library packages checked cold and recorded into the cache.
    pub library_misses: u64,
}

#[derive(Clone, Debug)]
struct CachedSyntaxDiagnostic {
    code: &'static str,
    span: (u32, u32),
    message: String,
}

#[derive(Clone, Debug)]
struct CachedParse {
    parse: fret_syntax::Parse,
    diagnostics: Vec<CachedSyntaxDiagnostic>,
}

/// Verified dependency library record keyed by content fingerprint.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VerifiedLibrary {
    /// True when the dependency library passed source lints with zero diagnostics under its
    /// exact manifest lint config, module sources, transitive dependencies, catalogs, and
    /// cross-package theme/row-template environment.
    pub(crate) clean: bool,
}

#[derive(Default)]
struct CacheState {
    parsed: HashMap<[u8; 32], Arc<CachedParse>>,
    parsed_order: VecDeque<[u8; 32]>,
    libraries: HashMap<[u8; 32], Arc<VerifiedLibrary>>,
    library_order: VecDeque<[u8; 32]>,
    stats: CacheStats,
}

/// Hostless in-memory compilation cache sharing parsed `@fret(1)` CSTs and verified dependency
/// library packages across repeated compilations (multi-story galleries, test suites, LSP, and
/// streaming previews).
#[derive(Clone, Default)]
pub struct CompiledPackageCache {
    state: Arc<Mutex<CacheState>>,
}

impl fmt::Debug for CompiledPackageCache {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stats = self.stats();
        formatter
            .debug_struct("CompiledPackageCache")
            .field("parse_hits", &stats.parse_hits)
            .field("parse_misses", &stats.parse_misses)
            .field("library_hits", &stats.library_hits)
            .field("library_misses", &stats.library_misses)
            .finish_non_exhaustive()
    }
}

impl CompiledPackageCache {
    /// Creates an empty, isolated compilation cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Process-wide default cache shared transparently by [`crate::compile_package`] and
    /// sibling entrypoints so multi-story test runs, galleries, and streaming compiles reuse
    /// unchanged registry CSTs and verified library packages without API boilerplate.
    pub(crate) fn shared_default() -> &'static Self {
        static DEFAULT: OnceLock<CompiledPackageCache> = OnceLock::new();
        DEFAULT.get_or_init(CompiledPackageCache::new)
    }

    /// Returns cumulative hit/miss counters observed by this cache instance.
    #[must_use]
    pub fn stats(&self) -> CacheStats {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.stats
    }

    /// Removes all cached CST parses and verified library entries while preserving counters.
    pub fn clear(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.parsed.clear();
        guard.parsed_order.clear();
        guard.libraries.clear();
        guard.library_order.clear();
    }

    pub(crate) fn parse_module(
        &self,
        path: &str,
        source: &str,
    ) -> (fret_syntax::Parse, Vec<CompilerDiagnostic>) {
        let key = blake3_hash(source.as_bytes());
        self.parse_with_key(key, path, || fret_syntax::parse(source))
    }

    pub(crate) fn parse_shared_module(
        &self,
        path: &str,
        source: Arc<str>,
    ) -> (fret_syntax::Parse, Vec<CompilerDiagnostic>) {
        let key = blake3_hash(source.as_bytes());
        self.parse_with_key(key, path, || fret_syntax::parse_shared(source))
    }

    fn parse_with_key(
        &self,
        key: [u8; 32],
        path: &str,
        parse_fn: impl FnOnce() -> fret_syntax::Parse,
    ) -> (fret_syntax::Parse, Vec<CompilerDiagnostic>) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.parsed.get(&key).cloned() {
                guard.stats.parse_hits = guard.stats.parse_hits.saturating_add(1);
                return materialize_parse(&entry, path);
            }
        }
        let parsed = parse_fn();
        let entry = Arc::new(build_cached_parse(parsed));
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.stats.parse_misses = guard.stats.parse_misses.saturating_add(1);
            if !guard.parsed.contains_key(&key) {
                while guard.parsed.len() >= MAX_PARSED_MODULES {
                    if let Some(oldest) = guard.parsed_order.pop_front() {
                        guard.parsed.remove(&oldest);
                    } else {
                        break;
                    }
                }
                guard.parsed.insert(key, Arc::clone(&entry));
                guard.parsed_order.push_back(key);
            }
        }
        materialize_parse(&entry, path)
    }

    pub(crate) fn lookup_verified_library(
        &self,
        fingerprint: [u8; 32],
    ) -> Option<Arc<VerifiedLibrary>> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.libraries.get(&fingerprint).cloned() {
            guard.stats.library_hits = guard.stats.library_hits.saturating_add(1);
            Some(entry)
        } else {
            guard.stats.library_misses = guard.stats.library_misses.saturating_add(1);
            None
        }
    }

    pub(crate) fn record_verified_library(&self, fingerprint: [u8; 32], entry: VerifiedLibrary) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.libraries.contains_key(&fingerprint) {
            return;
        }
        while guard.libraries.len() >= MAX_VERIFIED_LIBRARIES {
            if let Some(oldest) = guard.library_order.pop_front() {
                guard.libraries.remove(&oldest);
            } else {
                break;
            }
        }
        guard.libraries.insert(fingerprint, Arc::new(entry));
        guard.library_order.push_back(fingerprint);
    }
}

fn build_cached_parse(parse: fret_syntax::Parse) -> CachedParse {
    use fret_syntax::DiagnosticCode;
    let diagnostics = crate::module_syntax_diagnostics(&parse)
        .into_iter()
        .map(|diagnostic| match diagnostic {
            ModuleSyntaxDiagnostic::Fill { error, range } => CachedSyntaxDiagnostic {
                code: error.code(),
                span: (range.start, range.end),
                message: error.message().to_owned(),
            },
            ModuleSyntaxDiagnostic::Parser(d) => CachedSyntaxDiagnostic {
                code: if d.code == DiagnosticCode::UnsupportedGrammarRevision {
                    "E102"
                } else {
                    d.spec_code().unwrap_or("E101")
                },
                span: (d.range.start, d.range.end),
                message: d.message.clone(),
            },
        })
        .collect();
    CachedParse { parse, diagnostics }
}

fn materialize_parse(
    entry: &CachedParse,
    path: &str,
) -> (fret_syntax::Parse, Vec<CompilerDiagnostic>) {
    let diagnostics = entry
        .diagnostics
        .iter()
        .map(|item| {
            CompilerDiagnostic::error(item.code, path, Some(item.span), item.message.as_str())
        })
        .collect();
    (entry.parse.clone(), diagnostics)
}

fn hash_str(hasher: &mut Blake3Hasher, text: &str) {
    hasher.update(&(text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
}

/// Computes content-addressed BLAKE3-256 fingerprints for dependency library packages in an App
/// build. Every input that can influence `check_source_lints` on a dependency library is folded
/// into its fingerprint: manifest metadata & effective lint levels, transitive dependency
/// fingerprints, package & root control catalogs + host tags, module source bytes & emission
/// participation, external `row_template` targets, and external `theme` overrides targeting
/// schemas defined in the library or its transitive dependencies.
pub(crate) fn library_lint_fingerprints(
    program: &LinkedProgram,
    catalogs: &PackageCatalogs,
    row_templates: &BTreeSet<(usize, u32)>,
) -> Vec<Option<[u8; 32]>> {
    let pkg_count = program.packages.len();
    let mut fingerprints = vec![None; pkg_count];
    if program
        .packages
        .get(program.root)
        .is_none_or(|root| root.manifest.role != PackageRole::App)
    {
        return fingerprints;
    }

    let emitted: BTreeSet<usize> = program.emission_modules().iter().copied().collect();
    let mut pkg_modules = vec![Vec::<usize>::new(); pkg_count];
    for (id, module) in program.modules.iter().enumerate() {
        if let Some(bucket) = pkg_modules.get_mut(module.package) {
            bucket.push(id);
        }
    }

    // Collect external themes targeting each package's token schemas (module_package -> texts).
    let mut themes_by_schema_pkg = BTreeMap::<usize, Vec<(usize, String)>>::new();
    for (module_id, linked) in program.modules.iter().enumerate() {
        let theme_pkg = linked.package;
        for theme in linked.ast.themes() {
            let Some(schema_name) = theme.schema().map(|n| {
                n.segments()
                    .map(|t| t.text().to_owned())
                    .collect::<Vec<_>>()
                    .join("::")
            }) else {
                continue;
            };
            let Some(symbol) = program.resolve(module_id, &schema_name) else {
                continue;
            };
            if let Some(schema_mod) = program.modules.get(symbol.module) {
                themes_by_schema_pkg
                    .entry(schema_mod.package)
                    .or_default()
                    .push((theme_pkg, theme.syntax().text().to_owned()));
            }
        }
    }

    // Compute transitive dependency package closures for each library package.
    let mut closure = vec![BTreeSet::<usize>::new(); pkg_count];
    for (pkg, slot) in closure.iter_mut().enumerate() {
        let mut stack = vec![pkg];
        let mut seen = BTreeSet::new();
        while let Some(cur) = stack.pop() {
            if seen.insert(cur) {
                stack.extend(program.dependencies(cur).values().copied());
            }
        }
        *slot = seen;
    }

    struct FingerprintCtx<'a> {
        program: &'a LinkedProgram,
        catalogs: &'a PackageCatalogs,
        emitted: &'a BTreeSet<usize>,
        pkg_modules: &'a [Vec<usize>],
        row_templates: &'a BTreeSet<(usize, u32)>,
        themes_by_schema_pkg: &'a BTreeMap<usize, Vec<(usize, String)>>,
        closure: &'a [BTreeSet<usize>],
    }

    impl FingerprintCtx<'_> {
        // Compute bottom-up fingerprints with memoization over the acyclic package DAG.
        fn compute(&self, pkg: usize, memo: &mut [Option<Option<[u8; 32]>>]) -> Option<[u8; 32]> {
            if let Some(cached) = memo.get(pkg).and_then(|v| *v) {
                return cached;
            }
            // Sentinel to guard against any unexpected cycle.
            if let Some(slot) = memo.get_mut(pkg) {
                *slot = Some(None);
            }
            let package = self.program.packages.get(pkg)?;
            if pkg == self.program.root || package.manifest.role != PackageRole::Library {
                return None;
            }
            let mut dep_fps = Vec::new();
            for (dep_name, &dep_id) in self.program.dependencies(pkg) {
                let dep_fp = self.compute(dep_id, memo)?;
                dep_fps.push((dep_name.as_str(), dep_fp));
            }

            let mut hasher = Blake3Hasher::new();
            hasher.update(b"fret-lib-lints-v1");
            hash_str(&mut hasher, &package.manifest.name);
            for v in package.manifest.version {
                hasher.update(&v.to_le_bytes());
            }
            hasher.update(&[package.manifest.role as u8]);
            if let Some(i18n) = &package.manifest.i18n {
                hasher.update(&[1]);
                hash_str(&mut hasher, &i18n.canonical);
                hasher.update(&(i18n.locales.len() as u64).to_le_bytes());
                for locale in &i18n.locales {
                    hash_str(&mut hasher, locale);
                }
            } else {
                hasher.update(&[0]);
            }
            if let Some(controls) = &package.manifest.controls {
                hasher.update(&[1]);
                hash_str(&mut hasher, &controls.catalog);
            } else {
                hasher.update(&[0]);
            }
            for rule in BUILTIN_LINT_RULES {
                let level = package
                    .manifest
                    .lints
                    .effective_level(rule.name)
                    .map_or(0u8, |lvl| lvl as u8 + 1);
                hasher.update(&[level]);
            }
            hasher.update(&self.catalogs.fingerprint_for(pkg));

            hasher.update(&(dep_fps.len() as u64).to_le_bytes());
            for (dep_name, dep_fp) in dep_fps {
                hash_str(&mut hasher, dep_name);
                hasher.update(&dep_fp);
            }

            let mut mod_entries: Vec<(&str, [u8; 32], bool, usize)> = self
                .pkg_modules
                .get(pkg)
                .into_iter()
                .flatten()
                .filter_map(|&id| {
                    let linked = self.program.modules.get(id)?;
                    let rel = linked
                        .path
                        .strip_prefix(&package.root)
                        .unwrap_or(&linked.path)
                        .trim_start_matches('/');
                    let src_hash = blake3_hash(linked.ast.syntax().text().as_bytes());
                    Some((rel, src_hash, self.emitted.contains(&id), id))
                })
                .collect();
            mod_entries.sort_by(|a, b| a.0.cmp(b.0));
            hasher.update(&(mod_entries.len() as u64).to_le_bytes());
            for (rel, src_hash, is_emitted, mod_id) in mod_entries {
                hash_str(&mut hasher, rel);
                hasher.update(&src_hash);
                hasher.update(&[u8::from(is_emitted)]);
                for &(_, offset) in self.row_templates.range((mod_id, 0)..=(mod_id, u32::MAX)) {
                    hasher.update(&[1]);
                    hasher.update(&offset.to_le_bytes());
                }
                hasher.update(&[0]);
            }

            // Fold any external theme targeting a token schema inside this library's closure.
            let pkg_closure = self.closure.get(pkg)?;
            let mut ext_themes = Vec::<&str>::new();
            for &target_pkg in pkg_closure {
                if let Some(themes) = self.themes_by_schema_pkg.get(&target_pkg) {
                    for (theme_pkg, text) in themes {
                        if !pkg_closure.contains(theme_pkg) {
                            ext_themes.push(text.as_str());
                        }
                    }
                }
            }
            ext_themes.sort_unstable();
            hasher.update(&(ext_themes.len() as u64).to_le_bytes());
            for text in ext_themes {
                hash_str(&mut hasher, text);
            }

            let fp = hasher.finalize();
            if let Some(slot) = memo.get_mut(pkg) {
                *slot = Some(Some(fp));
            }
            Some(fp)
        }
    }

    let ctx = FingerprintCtx {
        program,
        catalogs,
        emitted: &emitted,
        pkg_modules: &pkg_modules,
        row_templates,
        themes_by_schema_pkg: &themes_by_schema_pkg,
        closure: &closure,
    };
    let mut memo = vec![None; pkg_count];
    for (pkg, slot) in fingerprints.iter_mut().enumerate() {
        *slot = ctx.compute(pkg, &mut memo);
    }
    fingerprints
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CompileOptions, MemoryPackageFs, compile_package_with_cache};

    fn app_with_library(lib_source: &str, app_source: &str, lib_lints: &str) -> MemoryPackageFs {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "lib/fret.toml",
            format!(
                "[package]\nname = \"@test/ui\"\nversion = \"1.0.0\"\nrole = \"library\"\n[exports]\n\".\" = \"src/index.fret\"\n{lib_lints}"
            ),
        );
        fs.insert_text("lib/src/index.fret", lib_source);
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname = \"app\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n[dependencies]\n\"@test/ui\" = { path = \"../lib\" }\n",
        );
        fs.insert_text("app/src/main.fret", app_source);
        fs
    }

    #[test]
    fn compiled_package_cache_reuses_csts_and_clean_library_with_exact_parity() {
        let lib = r#"@fret(1)
export tokens UiTokens {
    pad: Length = 8dp
    ink: Color = #ffffff
}
export component Badge(label: String) {
    frame(pad: $UiTokens.pad) { text(label, color: $UiTokens.ink) }
}
"#;
        let app_a = r#"@fret(1)
import { Badge } from "@test/ui"
export component Main() { Badge(label: "A") }
"#;
        let app_b = r#"@fret(1)
import { Badge } from "@test/ui"
export component Main() { Badge(label: "B") }
"#;
        let cache = CompiledPackageCache::new();
        let opts = CompileOptions::default();

        let fs_a = app_with_library(lib, app_a, "");
        let cold_a = compile_package_with_cache(&fs_a, "app", None, &opts, &cache);
        assert!(cold_a.fretb.is_some(), "{:#?}", cold_a.diagnostics);
        assert!(cold_a.diagnostics.is_empty(), "{:#?}", cold_a.diagnostics);
        assert_eq!(cache.stats().parse_misses, 2);
        assert_eq!(cache.stats().library_misses, 1);
        assert_eq!(cache.stats().library_hits, 0);

        let fs_b = app_with_library(lib, app_b, "");
        let warm_b = compile_package_with_cache(&fs_b, "app", None, &opts, &cache);
        assert!(warm_b.fretb.is_some(), "{:#?}", warm_b.diagnostics);
        assert!(warm_b.diagnostics.is_empty(), "{:#?}", warm_b.diagnostics);
        assert_eq!(cache.stats().parse_hits, 1);
        assert_eq!(cache.stats().library_hits, 1);

        // Byte-for-byte parity against an isolated cold compile.
        let fresh_cache = CompiledPackageCache::new();
        let cold_b = compile_package_with_cache(&fs_b, "app", None, &opts, &fresh_cache);
        assert_eq!(warm_b.fretb, cold_b.fretb);
        assert_eq!(warm_b.diagnostics, cold_b.diagnostics);
    }

    #[test]
    fn compiled_package_cache_invalidates_on_library_edit_lint_override_and_external_theme() {
        let lib_clean = r#"@fret(1)
export tokens UiTokens {
    pad: Length = 8dp
    ink: Color = #ffffff
}
export component Badge(label: String) {
    frame(pad: $UiTokens.pad) { text(label, color: $UiTokens.ink) }
}
"#;
        let lib_warning = r#"@fret(1)
export tokens UiTokens {
    pad: Length = 8dp
    ink: Color = #ffffff
}
export component Badge(label: String) {
    frame(pad: $UiTokens.pad) { text(label, color: #ff0000) }
}
"#;
        let app_plain = r#"@fret(1)
import { Badge } from "@test/ui"
export component Main() { Badge(label: "A") }
"#;
        let app_with_theme = r#"@fret(1)
import { Badge, UiTokens } from "@test/ui"
theme custom for UiTokens {
    pad = 12dp
}
export component Main() { frame @theme(apply: custom) { Badge(label: "A") } }
"#;

        let cache = CompiledPackageCache::new();
        let opts = CompileOptions::default();

        // Warm clean library.
        let fs1 = app_with_library(lib_clean, app_plain, "");
        let out1 = compile_package_with_cache(&fs1, "app", None, &opts, &cache);
        assert!(out1.diagnostics.is_empty(), "{:#?}", out1.diagnostics);
        assert_eq!(cache.stats().library_misses, 1);

        // Editing library to introduce a lint warning MUST miss and report the warning every time.
        let fs_warn =
            app_with_library(lib_warning, app_plain, "[lints]\nno_raw_color = \"warn\"\n");
        let out_w1 = compile_package_with_cache(&fs_warn, "app", None, &opts, &cache);
        assert!(
            out_w1.diagnostics.iter().any(|d| d.code == "no_raw_color"),
            "{:#?}",
            out_w1.diagnostics
        );
        // Second compile of warning library MUST NOT be skipped as clean.
        let out_w2 = compile_package_with_cache(&fs_warn, "app", None, &opts, &cache);
        assert_eq!(out_w1.diagnostics, out_w2.diagnostics);

        // An external App theme targeting UiTokens MUST change the library's fingerprint (cache miss).
        let misses_before_theme = cache.stats().library_misses;
        let fs_theme = app_with_library(lib_clean, app_with_theme, "");
        let out_t = compile_package_with_cache(&fs_theme, "app", None, &opts, &cache);
        assert!(out_t.fretb.is_some(), "{:#?}", out_t.diagnostics);
        assert_eq!(cache.stats().library_misses, misses_before_theme + 1);
    }
}
