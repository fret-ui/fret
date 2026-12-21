//! AST-verified executed coverage ledger tying reflected official exports to live mounted scenes.
//!
//! Adding a name to a static list cannot satisfy this gate: every exported component must be
//! instantiated in a `.fret` scenario or official story that actually compiles, mounts into
//! `FretTester`, paints non-empty nodes, and (for auxiliary sub-components) is proven reachable
//! through the owning library's parsed `.fret` component instantiation graph.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use fret_core::SeatId;
use fret_data::{DataStore, patch::MountOptions};
use fret_syntax::ast::{self, AstNode};
use fret_test::FretTester;
use fret_ui_assets::BuiltinAssetProvider;

use super::reflected_exported_components;
use crate::craft_harness::{APP_FONTS, pin_fonts};

/// Maps a package directory (`fret-ui-app`, `fret-ui-studio`, `fret-ui-game`, `recipes/hud`)
/// to its canonical `@fret_ui/*` package identifier.
fn package_id_for_dir(package_dir: &str) -> &'static str {
    match package_dir {
        "fret-ui-app" => "@fret_ui/app",
        "fret-ui-studio" => "@fret_ui/studio",
        "fret-ui-game" => "@fret_ui/game",
        "recipes/hud" => "@fret_ui/hud_recipes",
        other => panic!("unsupported official package dir {other:?}"),
    }
}

fn is_component_ident(ident: &str) -> bool {
    ident
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_uppercase())
}

fn import_source_text(import: &ast::Import) -> Option<String> {
    let raw = import.source()?.text().to_owned();
    fret_syntax::decode_string_literal(&raw)
}

/// Resolves a relative `.fret` import path (e.g. `./support/collections_page/index.fret`)
/// against a parent story URI (e.g. `@fret_ui/stories/src/app/collections.fret`).
fn resolve_relative_uri(base_uri: &str, rel: &str) -> Option<String> {
    if !rel.starts_with('.') {
        return None;
    }
    let (pkg_prefix, base_path) = base_uri.split_once("/src/")?;
    let mut parts: Vec<&str> = base_path.split('/').collect();
    parts.pop();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    Some(format!("{pkg_prefix}/src/{}", parts.join("/")))
}

/// Extracts every component name instantiated in `source` (plus local relative `.fret` modules
/// when `base_uri` is provided) that resolves to `target_package_id`.
pub(crate) fn extract_instantiated_package_components_recursive(
    source: &str,
    base_uri: Option<&str>,
    target_package_id: &str,
    visited: &mut BTreeSet<String>,
) -> BTreeSet<String> {
    let mut used = extract_instantiated_package_components(source, target_package_id);
    let Some(base_uri) = base_uri else {
        return used;
    };
    let parsed = fret_syntax::parse(source);
    if !parsed.is_ok() {
        return used;
    }
    let provider = BuiltinAssetProvider::new();
    let known_uris: BTreeSet<&str> = provider
        .manifest()
        .packages
        .iter()
        .flat_map(|p| p.assets.iter().map(|a| a.uri.as_str()))
        .collect();
    for import in parsed.root().descendants().filter_map(ast::Import::cast) {
        let Some(rel) = import_source_text(&import) else {
            continue;
        };
        if let Some(child_uri) = resolve_relative_uri(base_uri, &rel)
            && known_uris.contains(child_uri.as_str())
            && visited.insert(child_uri.clone())
        {
            let child_src = crate::package_fixtures::source(&child_uri);
            used.extend(extract_instantiated_package_components_recursive(
                child_src,
                Some(&child_uri),
                target_package_id,
                visited,
            ));
        }
    }
    used
}

/// Extracts every component name instantiated in `source` that resolves to `target_package_id`.
pub(crate) fn extract_instantiated_package_components(
    source: &str,
    target_package_id: &str,
) -> BTreeSet<String> {
    let parsed = fret_syntax::parse(source);
    assert!(
        parsed.is_ok(),
        "failed to parse executed scenario source: {:?}",
        parsed.diagnostics()
    );
    let root = parsed.root();

    let mut direct_bindings = BTreeMap::<String, String>::new();
    let mut namespace_aliases = BTreeSet::<String>::new();
    let mut bare_wildcard = false;

    for import in root.descendants().filter_map(ast::Import::cast) {
        let Some(pkg) = import_source_text(&import) else {
            continue;
        };
        let matches_pkg = pkg == target_package_id
            || pkg
                .strip_prefix(target_package_id)
                .is_some_and(|rest| rest.starts_with('/'));
        if !matches_pkg {
            continue;
        }
        let mut had_named_items = false;
        if let Some(selection) = import.selection() {
            for item in selection.items() {
                had_named_items = true;
                let Some(orig) = item
                    .name()
                    .and_then(|name| name.segments().last())
                    .map(|tok| tok.text().to_owned())
                else {
                    continue;
                };
                let local = item
                    .alias()
                    .and_then(|name| name.segments().last())
                    .map(|tok| tok.text().to_owned())
                    .unwrap_or_else(|| orig.clone());
                direct_bindings.insert(local, orig);
            }
        }
        if !had_named_items {
            if let Some(alias) = import
                .namespace_alias()
                .and_then(|name| name.segments().last())
                .map(|tok| tok.text().to_owned())
            {
                namespace_aliases.insert(alias);
            } else {
                bare_wildcard = true;
            }
        }
    }

    let mut used = BTreeSet::new();
    for node in root.descendants().filter_map(ast::Node::cast) {
        let Some(name) = node.name() else {
            continue;
        };
        let segs: Vec<String> = name.segments().map(|tok| tok.text().to_owned()).collect();
        match segs.as_slice() {
            [single] => {
                if let Some(original) = direct_bindings.get(single) {
                    if is_component_ident(original) {
                        used.insert(original.clone());
                    }
                } else if bare_wildcard && is_component_ident(single) {
                    used.insert(single.clone());
                }
            }
            [ns, member] if namespace_aliases.contains(ns) && is_component_ident(member) => {
                used.insert(member.clone());
            }
            _ => {}
        }
    }
    used
}

/// Parses every `.fret` source file inside an official library package and builds its
/// real component -> directly instantiated sub-component graph.
fn library_instantiation_graph(package_id: &str) -> BTreeMap<String, BTreeSet<String>> {
    let provider = BuiltinAssetProvider::new();
    let mut graph = BTreeMap::<String, BTreeSet<String>>::new();
    for pkg in &provider.manifest().packages {
        if pkg.package_id != package_id {
            continue;
        }
        for asset in &pkg.assets {
            if !asset.uri.ends_with(".fret") {
                continue;
            }
            let source = crate::package_fixtures::source(&asset.uri);
            let parsed = fret_syntax::parse(source);
            assert!(
                parsed.is_ok(),
                "{}: failed to parse library source: {:?}",
                asset.uri,
                parsed.diagnostics()
            );
            for comp in parsed.root().descendants().filter_map(ast::Component::cast) {
                let Some(owner) = comp
                    .name()
                    .and_then(|name| name.segments().last())
                    .map(|tok| tok.text().to_owned())
                else {
                    continue;
                };
                let entry = graph.entry(owner).or_default();
                for node in comp.syntax().descendants().filter_map(ast::Node::cast) {
                    let Some(callee) = node
                        .name()
                        .and_then(|name| name.segments().last())
                        .map(|tok| tok.text().to_owned())
                    else {
                        continue;
                    };
                    if is_component_ident(&callee) {
                        entry.insert(callee);
                    }
                }
            }
        }
    }
    graph
}

/// Runtime coverage ledger for one official library package.
pub(crate) struct ExecutedCoverage {
    package_dir: &'static str,
    package_id: &'static str,
    direct_mounted: BTreeSet<String>,
    scenarios_executed: usize,
}

impl ExecutedCoverage {
    pub(crate) fn new(package_dir: &'static str) -> Self {
        Self {
            package_dir,
            package_id: package_id_for_dir(package_dir),
            direct_mounted: BTreeSet::new(),
            scenarios_executed: 0,
        }
    }

    /// Compiles, mounts, pumps, verifies painted output, and records an official story URI.
    #[track_caller]
    pub(crate) fn mount_and_record_story(&mut self, story_uri: &str, viewport: (f32, f32)) {
        self.mount_and_record_story_with_roles(story_uri, viewport, &[]);
    }

    /// Compiles, mounts with explicit input seat roles, pumps, verifies painted output, and
    /// records an official story URI (including any local relative support modules it imports).
    #[track_caller]
    pub(crate) fn mount_and_record_story_with_roles(
        &mut self,
        story_uri: &str,
        viewport: (f32, f32),
        input_roles: &[(&str, SeatId)],
    ) {
        let blueprint = crate::package_fixtures::load(story_uri);
        let options = MountOptions {
            input_roles: input_roles
                .iter()
                .map(|&(name, seat)| (name.into(), seat))
                .collect(),
            ..MountOptions::default()
        };
        let mut ui = FretTester::mount_with_options(
            blueprint,
            "Story",
            viewport,
            crate::package_fixtures::standard_tags(),
            DataStore::new(),
            options,
        )
        .unwrap_or_else(|err| panic!("failed to mount story {story_uri}: {err:?}"));
        pin_fonts(&mut ui, APP_FONTS);
        ui.set_screen_overlay(true);
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(16)).unwrap();
        let painted = ui
            .tree
            .node_ids()
            .filter(|&id| ui.tree.is_painted(id))
            .count();
        assert!(
            painted > 0,
            "{} story {story_uri:?} mounted with zero painted nodes",
            self.package_id
        );
        let source = crate::package_fixtures::source(story_uri);
        let mut visited = BTreeSet::from([story_uri.to_owned()]);
        let found = extract_instantiated_package_components_recursive(
            source,
            Some(story_uri),
            self.package_id,
            &mut visited,
        );
        assert!(
            !found.is_empty(),
            "{} scenario {story_uri:?} instantiated zero components from {}",
            self.package_id,
            self.package_id
        );
        self.direct_mounted.extend(found);
        self.scenarios_executed += 1;
    }

    /// Compiles a multi-entry `.fret` module once, mounts every named entry, verifies painted
    /// output, and records the package components instantiated across those mounted entries.
    #[track_caller]
    pub(crate) fn mount_and_record_entries(
        &mut self,
        label: &str,
        source: &str,
        entries: &[(&str, (f32, f32))],
        store_fn: impl Fn(&str) -> DataStore,
    ) {
        let module =
            crate::package_fixtures::compile(source, crate::package_fixtures::standard_tags());
        for &(entry, viewport) in entries {
            let mut ui = FretTester::mount_compiled(
                Arc::clone(&module),
                entry,
                viewport,
                store_fn(entry),
                Default::default(),
            )
            .unwrap_or_else(|err| panic!("{label}::{entry} mount failed: {err:?}"));
            pin_fonts(&mut ui, APP_FONTS);
            ui.set_screen_overlay(true);
            ui.pump(Duration::ZERO).unwrap();
            ui.pump(Duration::from_millis(16)).unwrap();
            let painted = ui
                .tree
                .node_ids()
                .filter(|&id| ui.tree.is_painted(id))
                .count();
            assert!(
                painted > 0,
                "{} {label}::{entry} mounted with zero painted nodes",
                self.package_id
            );
        }
        let found = extract_instantiated_package_components(source, self.package_id);
        assert!(
            !found.is_empty(),
            "{} {label} instantiated zero components from {}",
            self.package_id,
            self.package_id
        );
        self.direct_mounted.extend(found);
        self.scenarios_executed += entries.len();
    }

    /// Asserts that `must_be_direct` were directly instantiated in mounted scenarios, AND that
    /// 100% of reflected exported components are covered via direct mount or a proven library AST
    /// instantiation edge from a directly mounted component.
    #[track_caller]
    pub(crate) fn assert_complete(&self, must_be_direct: &[&str]) {
        assert!(
            self.scenarios_executed > 0,
            "{}: no scenarios were executed",
            self.package_id
        );
        for &required in must_be_direct {
            assert!(
                self.direct_mounted.contains(required),
                "{}: required component {required:?} was not directly mounted in any executed scenario (direct={:?})",
                self.package_id,
                self.direct_mounted
            );
        }

        let reflected = reflected_exported_components(self.package_dir);
        assert!(
            !reflected.is_empty(),
            "{}: expected non-empty reflected component catalog",
            self.package_dir
        );

        let graph = library_instantiation_graph(self.package_id);
        let mut reachable = self.direct_mounted.clone();
        let mut queue: VecDeque<String> = self.direct_mounted.iter().cloned().collect();
        while let Some(current) = queue.pop_front() {
            if let Some(callees) = graph.get(&current) {
                for callee in callees {
                    if reachable.insert(callee.clone()) {
                        queue.push_back(callee.clone());
                    }
                }
            }
        }

        let covered_exports: BTreeSet<String> =
            reflected.intersection(&reachable).cloned().collect();
        let missing: Vec<_> = reflected.difference(&covered_exports).cloned().collect();
        assert!(
            missing.is_empty(),
            "{}: reflected exported components were NOT covered by any executed mounted scenario or transitive library AST instantiation: {missing:?}\n(direct_mounted={:?})",
            self.package_id,
            self.direct_mounted
        );
    }
}
