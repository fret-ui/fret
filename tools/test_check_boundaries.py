"""Regression checks for boundary diagnostics and Cargo resolution."""

import json
import os
import re
import subprocess
import sys
import unittest
import tomllib
from contextlib import redirect_stderr, redirect_stdout
from functools import cache, partial
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
from textwrap import dedent
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_boundaries


class MountedBundleTests(unittest.TestCase):
    def check(self, path, source):
        errors = []
        check_boundaries.check_mounted_bundle({check_boundaries.ROOT / path: source}, errors)
        return errors

    def test_mount_cannot_replace_the_receiver(self):
        for module, header in [
            ("runtime/mount.rs", "impl MountedBundle"),
            ("runtime/mount/reload/commit.rs", "impl crate::runtime::MountedBundle"),
            ("patch/reconcile.rs", "impl Commit for MountedBundle"),
            ("patch/reconcile/publication.rs", "impl<T: Fn() -> T> Commit<T> for crate::runtime::MountedBundle where T: Copy"),
            ("frame.rs", "impl<'a, T> MountedBundle<'a, T> where T: Copy"),
            ("frame.rs", "impl<F: Fn() -> u32> MountedBundle<F>"),
        ]:
            path = f"crates/fret-data/src/{module}"
            for call in [
                "std::mem::replace(self, next)", "core::mem::replace(self, next)",
                "std::ptr::replace(self, next)", "mem /* gap */ ::replace(\n self, next)",
                "use std::mem::replace; replace(self, next)", "use std::mem as m; m::replace(self, next)",
                "mem::replace::<_>(self, next)", "mem::replace(&mut *self, next)",
                "mem::swap(self, &mut next)", "swap(&mut next, (&mut *(self)))",
                "mem::take(self)", "take::<Vec<Option<T>>>((self))", "*self = next", "(*self) = next",
            ]:
                with self.subTest(path=path, call=call):
                    source = f"{header} {{ fn commit(&mut self) {{\n    {call};\n}} }}"
                    self.assertEqual(self.check(path, source), [
                        f"{path}:2: do not overwrite the entire MountedBundle receiver",
                    ])

    def test_nested_impl_restores_its_outer_owner(self):
        source = """impl MountedBundle {
            fn commit(&mut self, arg: impl Copy) -> impl Copy {
                impl Other { fn update(&mut self) { mem::take(self); } }
                *self = next;
            }
        }
        impl Other {
            fn update(&mut self) {
                impl MountedBundle { fn commit(&mut self) { swap(next, self); } }
                mem::take(self);
            }
        }"""
        path = "crates/fret-data/src/frame.rs"
        self.assertEqual(self.check(path, source), [
            f"{path}:{line}: do not overwrite the entire MountedBundle receiver" for line in (4, 9)
        ])

    def test_mount_allows_field_replacement_and_ignores_non_code(self):
        source = '''
            #[cfg(test)] mod tests { impl MountedBundle { fn reset(&mut self) { *self = next; } } }
            impl Invalidation { fn relink_mods(&mut self) { std::mem::replace(self, next); } }
            impl Trait<MountedBundle> for Other { fn update(&mut self) { *self = next; } }
            impl Wrapper<MountedBundle> { fn update(&mut self) { mem::take(self); } }
            impl MountedBundle {
                fn commit(&mut self) {
                    // std::mem::replace(self, staged)
                    let example = "mem::replace(self, next)";
                    std::mem::replace(&mut self.image, staged);
                    mem::replace(self.scratch.slot(), next);
                    mem::replace(other, next);
                    swap(&mut other, nested(self, next));
                    self.scratch.replace(self);
                    target.take::<_>(self);
                    (*self).bundle = next;
                    (*self.foo) = next;
                    let equal = *self == next;
                }
            }
        '''
        self.assertEqual(self.check("crates/fret-data/src/runtime/mount/dirty.rs", source), [])
        other = "impl MountedBundle { fn update(&mut self) { mem::take(self); } }"
        self.assertEqual(self.check("crates/fret-data/tests/mount.rs", other), [])

    def test_temporary_exceptions_are_narrow(self):
        exceptions = {
            "crates/fret-data/src/patch/reconcile.rs": "pub type MountedBlueprint = MountedBundle;",
            "crates/fret-data/src/patch/mod.rs": "pub use reconcile::MountedBlueprint;",
            "crates/fret-a11y/tests/suite/base_controls.rs": "mount: MountedBlueprint,",
            "crates/fret-a11y/tests/suite/live_controls.rs": "use fret_data::patch::MountedBlueprint;",
        }
        for path, source in exceptions.items():
            with self.subTest(path=path):
                self.assertEqual(self.check(path, source), [])
                self.assertIn("struct MountedBlueprint", self.check(path, "pub struct /* gap */\nr#MountedBlueprint;")[0])
                if "/patch/" in path:
                    self.assertTrue(self.check(path, "fn f(m: MountedBlueprint) {}"))
                    self.assertTrue(self.check(path, source + "\n" + source))

    def test_rustdoc_cannot_reintroduce_the_retired_name(self):
        for marker in ("///", "//!"):
            with self.subTest(marker=marker):
                source = f"// ordinary comment\n    {marker} See [`MountedBlueprint`]."
                self.assertEqual(self.check("src/lib.rs", source), [
                    "src/lib.rs:2: use MountedBundle instead of MountedBlueprint",
                ])
        self.assertEqual(self.check("src/lib.rs", "//// MountedBlueprint"), [])

    def test_generated_rust_cannot_restore_a_retired_reference(self):
        source = 'let code = r#"impl Generated {\nfn mount() -> MountedBlueprint {} }"#;'
        self.assertEqual(self.check("build.rs", source), [
            "build.rs:2: use MountedBundle instead of MountedBlueprint",
        ])

    def test_all_rust_targets_including_tests_and_standalone_workspaces(self):
        for path in ("src/lib.rs", "bridges/example/tests/run.rs", "site/example.rs", "benches/run.rs"):
            with self.subTest(path=path):
                self.assertTrue(self.check(path, "#[cfg(test)] type Mount = patch::MountedBlueprint;"))
                self.assertEqual(self.check(path, "// MountedBlueprint\nstruct MountedBundle;"), [])


class NodeLifecycleTests(unittest.TestCase):
    def check(self, name, text):
        path = check_boundaries.ROOT / "crates/fret-data/src/runtime/mount" / name
        errors = []
        check_boundaries.check_node_lifecycle({path: text}, errors)
        return errors

    def test_reload_cannot_unlink_individual_tables(self):
        for module, call in [("keyed_loop", "dirty. /* note */ unlink_nodes"),
                             ("scoped", "self.lifecycle.presentation_sites\n.remove_nodes"),
                             ("window", "mount.remove_node_tables"),
                             ("commit", "MountedBundle::remove_row_events"),
                             ("commit", "remove_node_tables")]:
            with self.subTest(module=module):
                path = f"reload/{module}.rs"
                self.assertIn("bypasses NodeLifecycle", self.check(path, f"{call}(nodes);")[0])
                self.assertEqual(self.check(path, f'// {call.splitlines()[0]}\nself.retire_nodes(nodes);'), [])

    def test_reload_scans_nested_production_files_only(self):
        for module in ("reload/mod.rs", "reload/pipeline.rs", "reload/new/transition.rs"):
            with self.subTest(module=module):
                source = """
                    #[cfg(test)] mod tests { fn helper() { dirty.unlink_nodes(); } }
                    #[test] fn helper() { mount.remove_row_events(); }
                    fn publish() {
                        #[cfg(all(test, feature = "source"))] { sites.remove_nodes(); }
                        mount.attach_node();
                    }
                """
                self.assertEqual(self.check(module, source), [])
                self.assertEqual(len(self.check(module, source + "sites.remove_nodes();")), 1)
        self.assertEqual(self.check("reload/tests.rs", "sites.remove_nodes();"), [])
        self.assertEqual(self.check("lifecycle.rs", "sites.remove_nodes();"), [])

    def test_rest_patterns_cannot_escape_the_lifecycle_module(self):
        for module in ("dirty.rs", "style/pass.rs", "reload/other.rs"):
            with self.subTest(module=module):
                self.assertEqual(len(self.check(module, "let NodeLifecycle { .. } = sidecars;")), 1)
                self.assertEqual(self.check(module, "#[cfg(test)] fn helper() { let NodeLifecycle { .. } = sidecars; }"), [])

    def test_individual_transitions_must_destructure_the_receiver(self):
        source = """
            impl NodeLifecycle {
                fn attach_node(&mut self) { let Self { tables } = self; }
                fn retire_nodes(&mut self) { self.tables.clear(); }
                fn rebase_scope(&mut self) { #[cfg(test)] let Self { tables } = self; }
                #[cfg(test)] fn test_only(&self) {}
            }
            impl NodeLifecycle {
                fn reorder(&mut self) { let Self { tables } = other; }
            }
        """
        errors = self.check("nested.rs", source)
        self.assertEqual(len(errors), 3)
        for name, error in zip(("retire_nodes", "rebase_scope", "reorder"), errors):
            self.assertIn(name, error)

    def test_sidecar_patterns_must_name_every_field(self):
        for pattern in ["NodeLifecycle { tables, .. }", "Self { tables, /* gap */ .. }"]:
            with self.subTest(pattern=pattern):
                source = "impl NodeLifecycle { fn retire_nodes(&mut self) { let " + pattern + " = self; } }"
                self.assertEqual(len(self.check("lifecycle.rs", source)), 1)
        self.assertEqual(self.check("lifecycle.rs", """
            impl Other { fn foo(self) { let Self { .. } = self; } }
            impl NodeLifecycle {
                fn attach_node(&mut self) {
                    let Self { tables: Tables { .. }, queries } = self;
                    let _ = "Self { .. }";
                    sites.remove_nodes(mount, indices);
                }
            }
        """), [])


class DiffArtifactTests(unittest.TestCase):
    def test_gpu_diff_saves_before_pixel_probes(self):
        source = (check_boundaries.ROOT / "kits/fret-editor-diff/tests/render.rs").read_text()
        parity = source.split("fn gpu_diff_parity()", 1)[1].split("#[test]", 1)[0]
        capture = parity.index("gpu.image.save_png(")
        self.assertLess(parity.index('var_os("FRET_GOLDEN_ARTIFACT_DIR")'), capture)
        self.assertLess(capture, parity.index("scene.verify(gpu.image.bytes())"))
        self.assertLess(capture, parity.index("gpu.assert_cpu_parity("))

    def test_gpu_diff_uses_uploaded_golden_directory(self):
        workflow = (Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml").read_text()
        steps = workflow.split("\n      - ")
        parity, = (step for step in steps if "--test render gpu_diff_parity" in step)
        directory = "${{ runner.temp }}/fret-golden-artifacts"
        self.assertIn(f"FRET_GOLDEN_ARTIFACT_DIR: {directory}", parity)
        self.assertTrue(any("upload-artifact" in step and directory in step for step in steps))


class PlatformNextestTests(unittest.TestCase):
    def test_platform_member_must_join_core_command(self):
        command = "cargo nextest run --locked --profile ci -p fret-core -p fret-host -p fret-platform-linux"
        members = {"fret-platform-linux", "fret-platform-future"}
        errors = []
        check_boundaries.check_platform_nextest(members, command + " -p fret-platform-future", errors)
        self.assertEqual(errors, [])
        check_boundaries.check_platform_nextest(members, command + " -p fret-platform-future-extra"
            " # -p fret-platform-future\ncargo nextest run -p fret-platform-future", errors)
        self.assertEqual(errors, [".github/workflows/ci.yml: core CPU nextest command missing -p fret-platform-future"])


class EditorContractTests(unittest.TestCase):
    def test_diff_workspace_registration_tracks_consumers(self):
        root = check_boundaries.ROOT
        kits = root / "kits"
        workspace = tomllib.loads((kits / "Cargo.toml").read_text())["workspace"]
        name = "fret-editor-diff"
        self.assertIn(name, workspace["members"])
        consumers = [tomllib.loads(p.read_text()).get("dependencies", {}).get(name, {})
                     for p in kits.glob("*/Cargo.toml")]
        self.assertEqual(name in workspace["dependencies"],
                         any(isinstance(d, dict) and d.get("workspace") for d in consumers))
        self.assertNotIn("patch.crates-io.fret-editor-diff.path", (root / ".github/workflows/ci.yml").read_text())

    def test_grammar_binding_exception_is_closed(self):
        grammar = Path("editors/tree-sitter-fret")
        original_grammar = check_boundaries.ROOT / grammar
        with TemporaryDirectory() as directory, patch.object(check_boundaries, "ROOT", Path(directory).resolve()):
            target = check_boundaries.ROOT / grammar
            (target / "bindings/rust").mkdir(parents=True)
            for relative in ("Cargo.toml", "bindings/rust/lib.rs"):
                (target / relative).write_bytes((original_grammar / relative).read_bytes())
            errors = []
            check_boundaries.check_grammar_binding(errors)
            self.assertEqual(errors, [])
            for path, addition, message in (
                ("build.rs", "unsafe fn extra() {}", "unexpected unsafe in build.rs"),
                ("bindings/rust/lib.rs", "unsafe impl Sync for Extra {}", "unexpected unsafe in bindings"),
                ("Cargo.toml", '\n[dependencies.extra]\nversion = "1"', "in dependencies"),
                ("Cargo.toml", '\n[target.\'cfg(unix)\'.build-dependencies]\nextra = "1"', "in build-dependencies"),
            ):
                with self.subTest(path=path):
                    file = target / path
                    original = file.read_text() if file.exists() else ""
                    file.write_text(original + addition)
                    errors = []
                    check_boundaries.check_grammar_binding(errors)
                    self.assertIn(message, str(errors))
                    file.write_text(original)

    def test_core_owns_editor_contracts(self):
        root = check_boundaries.ROOT / "crates"
        errors = []
        check_boundaries.check_editor_contracts({
            root / "fret-core/src/text.rs": "// pub struct TextEditReceipt {}",
            root / "fret-host/src/text.rs": "pub trait TextInputTarget {}",
        }, errors)
        self.assertTrue(any("TextInputTarget must be owned by fret-core" in e for e in errors))
        self.assertTrue(any("missing editor contracts" in e and "TextEditReceipt" in e for e in errors))
        self.assertEqual(check_boundaries.ALLOWED_INTERNAL_DEPS["fret-core"], {"fret-render"})
        self.assertEqual(check_boundaries.ALLOWED_INTERNAL_DEPS["fret-a11y"], {"fret-core"})

    def test_editor_test_dependencies_cannot_pull_in_higher_layers(self):
        for owner, dep in (("fret-a11y", "fret-host"), ("fret-core", "fret-data")):
            errors = []
            check_boundaries.check_workspace_edges({
                "name": owner,
                "manifest_path": check_boundaries.ROOT / "crates" / owner / "Cargo.toml",
                "dependencies": [{"name": dep, "kind": "dev"}],
            }, errors)
            self.assertEqual(len(errors), 1)

    def test_production_editor_reachability_and_kit_duplicates(self):
        root = check_boundaries.ROOT
        core = root / "crates/fret-core/src"
        contracts = "\n".join(f"pub {kind} {name} {{}}" for name, kind in check_boundaries.EDITOR_CONTRACTS.items())
        for declaration in ["", "#[cfg(test)] mod editor;", "mod editor;"]:
            errors = []
            sources = {core / "lib.rs": declaration, core / "editor.rs": contracts}
            check_boundaries.check_editor_contracts(sources, errors)
            self.assertEqual(bool(errors), declaration != "mod editor;")
        for prefix in ["#[cfg(test)] ", ""]:
            errors = []
            sources[core / "editor.rs"] = prefix + contracts
            sources[root / "kits/widget/src/lib.rs"] = "pub trait TextInputTarget {}"
            check_boundaries.check_editor_contracts(sources, errors)
            self.assertTrue(any("kits/widget" in error for error in errors))
            self.assertEqual(any("missing editor" in error for error in errors), bool(prefix))

    def test_indirect_dev_edges_follow_only_production_dependencies(self):
        package = {"name": "fret-core", "manifest_path": check_boundaries.ROOT / "crates/fret-core/Cargo.toml",
                   "dependencies": [{"name": "fret-driver", "kind": "dev"}]}
        for kind in [None, "dev"]:
            errors = []
            graph = {"fret-driver": {"dependencies": [{"name": "fret-data", "kind": kind}]}}
            check_boundaries.check_workspace_edges(package, errors, graph)
            self.assertEqual(bool(errors), kind is None)

    def test_host_golden_renderer_is_native_test_only(self):
        native = 'cfg(not(target_arch = "wasm32"))'
        for kind, target, defaults, allowed in [
            ("dev", native, False, True), (None, native, False, False),
            ("build", native, False, False), ("dev", None, False, False),
            ("dev", native, True, False),
        ]:
            errors = []
            check_boundaries.check_workspace_edges({
                "name": "fret-host",
                "manifest_path": check_boundaries.ROOT / "crates/fret-host/Cargo.toml",
                "dependencies": [{"name": "fret-test", "kind": kind, "target": target,
                                  "uses_default_features": defaults}],
            }, errors)
            self.assertEqual(len(errors), 0 if allowed else 1)

    def test_kit_edges_include_renames_build_and_test_targets(self):
        for name in ("fret-core", "fret-a11y", "fret-host"):
            errors = []
            check_boundaries.check_workspace_edges({
                "name": name,
                "manifest_path": check_boundaries.ROOT / "crates" / name / "Cargo.toml",
                "dependencies": [
                    {"name": "fret-editor", "rename": "editor", "kind": None},
                    {"name": "fret-editor", "kind": "build", "target": "cfg(windows)"},
                    {"name": "arbitrary", "kind": "dev", "path": str(check_boundaries.ROOT / "kits/arbitrary")},
                ],
            }, errors)
            self.assertEqual(len(errors), 3)


class CompilerCstTests(unittest.TestCase):
    base = check_boundaries.ROOT / "crates/fret-compiler/src"

    def test_g02_rejects_parser_references_across_semantic_layers(self):
        for layer in ("hir", "sema", "query", "hir_emit", "hir_lint", "model", "public_interface", "emit"):
            with self.subTest(layer=layer):
                errors = []
                source = "use fret_syntax :: ast;\nfn f(_: SyntaxNode, _: SyntaxKind, _: GreenNode, _: GreenToken) {}"
                check_boundaries.check_compiler_cst({self.base / layer / "nested/mod.rs": source}, errors)
                self.assertEqual(len(errors), 5)
                self.assertIn("G02", errors[0])
                self.assertIn(":2:", errors[1])

    def test_g02_allows_frontends_and_non_code(self):
        errors = []
        check_boundaries.check_compiler_cst({
            self.base / "hir/lower.rs": "use fret_syntax::ast;",
            self.base / "query/frontend.rs": "type T = SyntaxNode;",
            self.base / "emit.rs": '/* GreenNode */ const S: &str = "SyntaxKind"; // GreenToken',
            self.base / "sema/mod.rs": "struct SyntaxNodeCount;",
        }, errors)
        self.assertEqual(errors, [])


class CompilerTypeLabelTests(unittest.TestCase):
    base = check_boundaries.ROOT / "crates/fret-compiler/src"

    layers = ("hir_emit", "public_interface", "emit", "model")

    def test_rejects_type_parsing_in_projections(self):
        source = """// resolve_label_ty
fn resolve_label_sema_ty() { resolve_label_ty(split_top_level_label(s)) }
s.strip_prefix /* comment */ ("List<"); s.strip_prefix('{');
let example = "resolve_label_ty"; path.strip_prefix("assets/");"""
        for layer in self.layers:
            with self.subTest(layer=layer):
                errors = []
                check_boundaries.check_compiler_type_labels({
                    self.base / layer / "nested/mod.rs": source,
                    self.base / "sema/mod.rs": source,
                }, errors)
                self.assertEqual(len(errors), 5, errors)
                self.assertIn(":3:", errors[-1])

    def test_type_label_delimiters_and_raw_literals(self):
        prefixes = ["List<", "KeyedTable<", "Option<", "VirtualAdapter<", "VirtualCell<", "(", "{"]
        suffixes = ["?", ">", ")", "}"]
        cases = [(method, value) for method in ("starts_with", "strip_prefix") for value in prefixes]
        cases += [(method, value) for method in ("ends_with", "strip_suffix") for value in suffixes]
        for method, value in cases:
            with self.subTest(method=method, value=value):
                literals = [f'"{value}"', f'r"{value}"', f'r##"{value}"##']
                if len(value) == 1:
                    literals.append(repr(value))
                source = "\n".join(f'label.r#{method} /* gap */ ({lit});' for lit in literals)
                errors = []
                check_boundaries.check_compiler_type_labels({self.base / "emit.rs": source}, errors)
                self.assertEqual(len(errors), len(literals), errors)

    def test_display_formatting_and_unrelated_paths_are_allowed(self):
        errors = []
        check_boundaries.check_compiler_type_labels({
            self.base / "model/types.rs": '''label.push_str("List<"); label.push('>');''',
            self.base / "model/resources.rs": 'path.strip_prefix("assets/"); path.ends_with(".png");',
            self.base / "emit/mod.rs": '''/* x.starts_with("Option<") */ let s = r#"x.strip_suffix('?')"#;''',
        }, errors)
        self.assertEqual(errors, [])

    def test_real_projections_use_structured_types(self):
        errors = []
        sources = {path: path.read_text(encoding="utf-8") for layer in self.layers
                   for path in (self.base / layer).rglob("*.rs")}
        self.assertTrue(sources)
        check_boundaries.check_compiler_type_labels(sources, errors)
        self.assertEqual(errors, [])


class FloatingBoundaryTests(unittest.TestCase):
    def test_only_production_controls_must_use_floating(self):
        base = check_boundaries.ROOT / "crates" / "fret-base" / "src"
        sources = {
            base / "controls" / "menu.rs": '''
fn present() {
    fret_core::behaviors::Layer /* comment */ :: new(root, kind);
    tree . open_layer(surface, layer);
    UiTree::open_layer_for_seat(tree, surface, layer, seat);
    tree.r#open_presentation(request);
    tree.open_layer_with_command_context(surface, layer, context);
    UiTree::open_portal_overlay_for_seat(tree, host, layer, anchor, seat);
    tree.replace_presentation(opening, request);
    tree.open_portal_overlay(host, layer, anchor);
    floating.present(tree, request);
    let label = "tree.open_layer(surface, layer)";
}
#[cfg(test)]
mod fixture;
#[cfg(all(test, feature = "gpu"))]
fn test_open() { tree.open_presentation(request); }
''',
            base / "controls" / "menu" / "fixture.rs": "fn make() { tree.open_layer(surface, layer); }",
            base / "overlay.rs": "fn open() { tree.open_presentation(request); }",
        }
        errors = []
        check_boundaries.check_base_floating(sources, errors)
        self.assertEqual([message.split(":")[1:3] for message in errors], [
            ["3", " Layer"], ["4", " open_layer; use BaseRuntime's floating subsystem"],
            ["5", " open_layer_for_seat; use BaseRuntime's floating subsystem"],
            ["6", " open_presentation; use BaseRuntime's floating subsystem"],
            ["7", " open_layer_with_command_context; use BaseRuntime's floating subsystem"],
            ["8", " open_portal_overlay_for_seat; use BaseRuntime's floating subsystem"],
            ["9", " replace_presentation; use BaseRuntime's floating subsystem"],
            ["10", " open_portal_overlay; use BaseRuntime's floating subsystem"],
        ])
        self.assertTrue(all("src/controls/menu.rs" in message for message in errors))


class BaseSeatBoundaryTests(unittest.TestCase):
    def test_unscoped_hit_tests_are_rejected_independently_of_receiver(self):
        base = check_boundaries.ROOT / "crates" / "fret-base" / "src"
        source = '''fn before() {
    ui.hit_test(root, point);
    self.ui /* receiver */ . r#hit_test(root, point);
    fret_core::UiTree::hit_test(ui, root, point);
    let hit = Alias::hit_test_with;
    context.hit_at(ui, point);
    input.hit_at(point);
    let sample = "ui.hit_test(root, point)";
}
#[cfg(test)]
mod tests { fn probe() { ui.hit_test(root, point); } }
#[cfg(all(test, feature = "extra"))]
mod fixture;
fn after() { ui.hit_test_with(root, point, filter); }
'''
        errors = []
        check_boundaries.check_base_seat_hygiene({
            base / "lib.rs": source,
            base / "fixture.rs": "fn probe() { UiTree::hit_test(ui, root, point); }",
        }, errors)
        self.assertEqual([error.split(":")[1] for error in errors], ["2", "3", "4", "5", "14"])
        self.assertTrue(all("InputContext" in error for error in errors))


class ImplicitPrimaryBoundaryTests(unittest.TestCase):
    def test_kit_calls_require_a_seat_and_ignore_tests_comments_and_literals(self):
        src = check_boundaries.ROOT / "kits/example/src"
        errors = []
        check_boundaries.check_implicit_primary({
            src / "lib.rs": r'''fn production() {
    ui /* nested /* obsolete */ example */ . r#can_interact_in(surface, x, kind);
    let _ = ui.input_modifiers(/* no args */);
    ui.can_interact_for_seat(surface, seat, x, kind);
    ui.input_modifiers_for_seat(surface, seat);
    let _ = r#"ui.input_modifiers()"#;
    // ui.can_interact_in(surface, x, kind);
    #[cfg(test)]
    { ui.input_modifiers(); }
}
#[cfg(test)]
mod tests { fn probe() { ui.can_interact_in(surface, x, kind); } }
#[cfg(all(test, feature = "fixtures"))]
mod fixture;
#[cfg(any(test, feature = "host"))]
fn also_production() { ui.input_modifiers(); }
''',
            src / "fixture.rs": "fn probe() { ui.input_modifiers(); }",
        }, errors)
        self.assertEqual([message.split(":")[1] for message in errors], ["2", "3", "16"])

    def test_ufcs_calls_and_function_references_require_explicit_seats(self):
        src = check_boundaries.ROOT / "kits/example/src/lib.rs"
        errors = []
        check_boundaries.check_implicit_primary({src: """fn run() {
    UiTree::can_interact_in(ui, surface, node, intent);
    fret_core::UiTree::input_modifiers(ui);
    let _ = Alias::input_modifiers;
    let _ = Alias::input_modifiers_for_seat;
}
"""}, errors)
        self.assertEqual([message.split(":")[1] for message in errors], ["2", "3", "4"])

    def test_raw_and_escaped_path_attributes_classify_shared_test_modules(self):
        src = check_boundaries.ROOT / "kits/example/src"
        sources = {
            src / "lib.rs": r'''#[cfg(test)]
#[path = r#"fixtures\outer.rs"#]
mod tests;
#[path = "fixtures\\shared.rs"]
mod production;
''',
            src / "fixtures/outer.rs": r'''#[path = r"nested.rs"]
mod nested;
#[path = "shared.rs"]
mod shared;
''',
            src / "fixtures/nested.rs": "fn probe() { ui.input_modifiers(); }",
            src / "fixtures/shared.rs": "fn probe() { ui.input_modifiers(); }",
        }
        errors = []
        check_boundaries.check_implicit_primary(sources, errors)
        self.assertEqual([message.split(":")[0] for message in errors], ["kits/example/src/fixtures/shared.rs"])


class RegistrySSOTBoundaryTests(unittest.TestCase):
    def diagnostics(self, registry, source):
        relative = f"registries/fret-ui-{registry}/src/components/sample.fret"
        errors = []
        check_boundaries.check_official_registry_sources({
            check_boundaries.ROOT / relative: dedent(source).lstrip("\n"),
        }, errors)
        return [error.removeprefix(relative + ":") for error in errors]

    def test_raw_shells_are_found_in_composites_in_both_registries(self):
        for registry in ("app", "studio"):
            with self.subTest(registry=registry):
                errors = self.diagnostics(registry, '''\
                    @fret(1)
                    export(package) component Toolbar<T>(item: T) {
                        event activate()
                        button /* spacing */ (key: "first")
                        if true {
                            row &target(w: .fit)
                                as export part target: Skin<Paint>
                                @visual_from(&target, .hover) {
                                on /* spacing */ click => emit self::activate()
                            }
                        }
                        col { on click => emit self::activate() }
                        for i in [1] key i {
                            frame() { on click => { emit self::activate() } }
                        }
                        row { Button(label: "Open") { on click => emit self::activate() } }
                        button &last
                    }
                    ''')
                self.assertEqual([error.split(". ")[0] for error in errors], [
                    "4: Toolbar uses raw button", "6: Toolbar uses raw row", "12: Toolbar uses raw col",
                    "14: Toolbar uses raw frame", "17: Toolbar uses raw button",
                ])

    def test_primitive_allowance_does_not_extend_to_non_activation_controllers_or_triggers(self):
        errors = self.diagnostics("studio", '''\
            @fret(1)
            export component Button() { button() }
            export component IconButton() { button() }
            component MenuTrigger() { frame { on click => emit open() } }
            component ControllerWrapper()
                wraps headless::Button { row { on click => emit open() } }
            component ButtonWithNestedShell()
                wraps headless::Button {
                    row {
                        on click => emit open()
                        button()
                    }
                }
            component SliderWithNestedShell()
                wraps headless::Slider {
                    slider() {
                        button() as export part thumb: Skin<Paint> {}
                        button()
                        row { on click => emit bypass() }
                    }
                }
            component ToolbarButton() { button() }
            component OtherWrapper() wraps extension::Button { button() }
            ''')
        self.assertEqual([error.split(". ")[0] for error in errors], [
            "4: MenuTrigger uses raw frame",
            "11: ButtonWithNestedShell uses raw button",
            "18: SliderWithNestedShell uses raw button",
            "19: SliderWithNestedShell uses raw row",
            "22: ToolbarButton uses raw button",
            "23: OtherWrapper uses raw button",
        ])

    def test_shells_ignore_comments_literals_pure_calls_and_nested_handlers(self):
        errors = self.diagnostics("app", r'''
            @fret(1)
            fn button() -> Int = 42
            component Sample() {
                /* button() /* row { on click => emit pick() } */ */
                // frame { on click => emit pick() }
                let plain: String? = "button(\"label\")"
                let raw = r##"\"} component Fake() { button() }"##
                let format = f"{f"{plain ?? "} button() //"}"} {{on click =>}}"
                let count =
                    button()
                let small = 1 >
                    button()
                out quantity: Int { button() }
                frame { Button(label: "label") { on click => emit pick() } }
                row { on press => emit down() }
                col { text("on click =>") }
            }
            ''')
        self.assertEqual(errors, [])

    def test_only_required_bool_component_and_skin_parameters_duplicate_contrast(self):
        for registry in ("app", "studio"):
            with self.subTest(registry=registry):
                errors = self.diagnostics(registry, '''\
                    @fret(1)
                    fn preference(high_contrast: Bool) -> Bool = high_contrast
                    struct Preferences { high_contrast: Bool }
                    skin Palette(high_contrast /* spacing */ : Bool = false) { }
                    export component Wrapper<A>(
                        options: Preferences = { high_contrast: false },
                        inout high_contrast: Bool,
                    ) wraps headless::Button { button() }
                    component Optional(high_contrast: Bool? = null) { }
                    component Variant(high_contrast: ContrastChoice) { }
                    component Ambient() { let high_contrast = $env.prefers_high_contrast }
                    ''')
                self.assertEqual([error.split(". ")[0] for error in errors], [
                    "4: Palette duplicates high_contrast: Bool", "7: Wrapper duplicates high_contrast: Bool",
                ])

    def test_only_studio_cannot_redefine_the_modal_scrim_policy(self):
        source = '''\
            @fret(1)
            export(package) struct ModalScrim { color: Color; blur: Length }
            fn modal_scrim() -> ModalScrim = { color: #0008, blur: 6dp }
            component Overlay() wraps headless::Dialog {
                col(scrim_color: #0008,
                    scrim_blur: $env.prefers_reduced_transparency ? 0px : 6dp) {
                    stack &modal_scrim(size: 100%, bg: #0008)
                    frame(size: 100%, bg: $StudioTokens.scrim.modal)
                }
            }
            component RawPalette() { command_palette(backdrop_blur: 20dp) }
            '''
        errors = self.diagnostics("studio", source)
        self.assertEqual([error.split(". ")[0] for error in errors], [
            "2: duplicate modal_scrim policy", "3: duplicate modal_scrim policy",
            "5: raw scrim_color", "6: raw scrim_blur", "7: raw modal scrim node", "8: raw modal scrim node",
            "11: raw backdrop_blur",
        ])
        self.assertEqual(self.diagnostics("app", source), [])

    def test_studio_can_use_shared_scrim_results_and_controller_theme_colors(self):
        errors = self.diagnostics("studio", '''\
            @fret(1)
            import { modal_scrim } from "./overlay_motion.fret"
            export component Palette() wraps headless::CommandPalette {
                col(scrim_color: $StudioTokens.scrim.modal) {
                    frame(backdrop_blur: 6dp) {}
                    ModalDialog() {}
                }
            }
            component Overlay() wraps headless::Dialog {
                let shade: ModalScrim = modal_scrim($env.prefers_high_contrast, $env.prefers_reduced_transparency)
                col(scrim_color: shade.color, scrim_blur: modal_scrim(false, false).blur) {
                    if true {
                        frame(scrim_blur: shade.blur) {}
                    }
                    if false {
                        let shade = { color: #0008, blur: 4dp }
                        col(scrim_color: shade.color) {}
                    }
                }
            }
            ''')
        self.assertEqual([error.split(". ")[0] for error in errors], ["17: raw scrim_color"])

    def test_existing_shell_allowance_covers_one_node_with_the_recorded_part(self):
        errors = self.diagnostics("app", '''\
            @fret(1)
            component DataTable() {
                button() as export part column: Skin<Paint> {}
                button() as export part column: Skin<Paint> {}
                button() as export part extra: Skin<Paint> {}
            }
            ''')
        self.assertEqual([error.split(". ")[0] for error in errors], [
            "4: DataTable uses raw button", "5: DataTable uses raw button",
        ])

    def test_compound_overlay_dismissal_parts_pass_while_arbitrary_parts_still_fail(self):
        for registry in ("app", "studio"):
            with self.subTest(registry=registry):
                errors = self.diagnostics(registry, '''\
                    @fret(1)
                    export component DialogTrigger() {
                        row() @wire(headless::Dialog::Trigger) as export part trigger: Skin<Paint> {
                            on click => emit open()
                        }
                    }
                    export component DialogClose() {
                        button() @wire(headless::Dialog::Close) as export part close: Skin<Paint> {}
                    }
                    export component AlertDialogCancel() {
                        row() @wire(headless::AlertDialog::SafeAction) as export part safe_action: Skin<Paint> {
                            on click => emit cancel()
                        }
                    }
                    export component AuthoredClose() {
                        button() @wire(headless::Dialog::AuthoredClose) as export part authored_close: Skin<Paint> {}
                    }
                    export component CommandItem() {
                        row(item_key: "run") @wire(headless::CommandPalette::Option) as export part option: Skin<Paint> {
                            on click => emit select()
                        }
                    }
                    export component ArbitraryParts() {
                        button() as export part extra: Skin<Paint> {}
                        row() as export part body: Skin<Paint> {
                            on click => emit activate()
                        }
                        button() as export part root: Skin<Paint> {}
                        button()
                    }
                    ''')
                self.assertEqual([error.split(". ")[0] for error in errors], [
                    "24: ArbitraryParts uses raw button",
                    "25: ArbitraryParts uses raw row",
                    "28: ArbitraryParts uses raw button",
                    "29: ArbitraryParts uses raw button",
                ])

    def test_option_cannot_disguise_raw_actions(self):
        errors = self.diagnostics("app", """@fret(1)
            component ToolbarAction() {
                row(item_key: "run") as export part option { on click => emit run() }
            }
            component CommandItem() {
                button(item_key: "run") as export part option {}
            }
            """)
        self.assertEqual([error.split(". ")[0] for error in errors], [
            "3: ToolbarAction uses raw row", "6: CommandItem uses raw button",
        ])

    def test_paths_outside_canonical_app_and_studio_sources_are_ignored(self):
        root = check_boundaries.ROOT
        errors = []
        check_boundaries.check_official_registry_sources({
            root / path: "@fret(1)\ncomponent Toolbar() { button() }"
            for path in (
                "registries/sample.fret", "registries/fret-ui-app/tests/example.fret",
                "registries/fret-ui-game/src/example.fret", "kits/fret-ui-assets/assets/fret-ui-app/src/example.fret",
            )
        }, errors)
        self.assertEqual(errors, [])

    def test_full_registry_scan_rejects_unconsumed_existing_shell_allowances(self):
        root = check_boundaries.ROOT
        errors = []
        check_boundaries.check_official_registry_sources({
            root / "registries/fret-ui-app/src/sample.fret": "@fret(1)\ncomponent CleanApp() { row {} }",
            root / "registries/fret-ui-studio/src/sample.fret": "@fret(1)\ncomponent CleanStudio() { row {} }",
        }, errors)
        self.assertEqual(len(errors), len(check_boundaries.EXISTING_REGISTRY_SHELLS))
        self.assertTrue(all("stale EXISTING_REGISTRY_SHELLS entry" in error for error in errors))
        for retired in (
            "DialogActions", "DialogPanel", "SafeAction",
            "DopeSheet", "GradientRamp", "LogSelection", "TimelineEditor", "TimelineRuler",
        ):
            self.assertFalse(
                any(entry[1] == retired for entry in check_boundaries.EXISTING_REGISTRY_SHELLS),
                f"{retired} should be removed from EXISTING_REGISTRY_SHELLS",
            )


class LegacyRustSymbolBoundaryTests(unittest.TestCase):
    def test_bare_legacy_declarations_include_raw_identifiers_and_private_items(self):
        for directory in ("crates/a/src", "kits/b/src", "platform/c/src", "fuzz/src"):
            with self.subTest(directory=directory):
                src = check_boundaries.ROOT / directory
                errors = []
                check_boundaries.check_legacy_rust_symbols({
                    src / "lib.rs": "pub async fn /* gap */ r#legacy() {}\n#[cfg(test)] mod fixture;",
                    src / "constants.rs": "impl Sample { const LEGACY: bool = true; }",
                    src / "fixture.rs": "fn legacy() {} const LEGACY: u8 = 0;",
                    src / "other.rs": '''
// fn legacy() {}
const LABEL: &str = "const LEGACY";
#[cfg(test)] mod tests { fn legacy() {} const LEGACY: u8 = 0; }
fn legacyless() { let legacy = 1; }
const LEGACYLESS: u8 = 1;
''',
                }, errors)
                self.assertEqual([e.split("symbol ")[-1] for e in errors], ["const LEGACY", "fn legacy"])

    def test_bare_legacy_exports_and_statics(self):
        path = check_boundaries.ROOT / "crates/sample/src/lib.rs"
        for name in ("legacy", "LEGACY", "r#legacy", "r#LEGACY"):
            with self.subTest(name=name):
                errors = []
                check_boundaries.check_legacy_rust_symbols({path: f"""
pub use api::call as {name};
static {name}: usize = 0;
pub static mut {name}: usize = 0;
#[macro_export] macro_rules! {name} {{ () => {{}} }}
use api::call as {name};
pub use api::{name} as current;
macro_rules! {name} {{ () => {{}} }}
static {name}LESS: usize = 0;
#[cfg(test)] static {name}: usize = 0;
"""}, errors)
                plain = name.removeprefix("r#")
                self.assertEqual([e.split("symbol ")[-1] for e in errors], [
                    f"public re-export {plain}", f"static {plain}", f"static {plain}",
                    f"exported macro {plain}",
                ])

    def test_private_declarations_and_public_symbol_names_in_both_workspaces(self):
        root = check_boundaries.ROOT
        errors = []
        check_boundaries.check_legacy_rust_symbols({
            root / "crates/sample/src/lib.rs": '''\
fn /* comment */ r#legacy_decode() {}
pub async fn legacy_fetch() {}
struct LegacyPayload;
pub enum LegacyState { Ready }
mod legacywire {}
pub(crate) mod legacy_support;
const LEGACY_LIMIT: usize = 4;
''',
            root / "kits/sample/src/shape.rs": '''\
pub(in crate) type legacy_buffer = Vec<u8>;
pub static mut legacy_state: bool = false;
pub struct Buffer { pub(crate) legacy_len: usize, legacy_storage: Vec<u8> }
pub use external::{item as legacy_alias, legacy_unchanged, legacy_call as current};
''',
        }, errors)
        self.assertEqual([error.split(": pre-release legacy Rust symbol ") for error in errors], [
            ["crates/sample/src/lib.rs:1", "fn legacy_decode"],
            ["crates/sample/src/lib.rs:2", "fn legacy_fetch"],
            ["crates/sample/src/lib.rs:3", "struct LegacyPayload"],
            ["crates/sample/src/lib.rs:4", "enum LegacyState"],
            ["crates/sample/src/lib.rs:5", "mod legacywire"],
            ["crates/sample/src/lib.rs:6", "mod legacy_support"],
            ["crates/sample/src/lib.rs:7", "const LEGACY_LIMIT"],
            ["kits/sample/src/shape.rs:1", "public type legacy_buffer"],
            ["kits/sample/src/shape.rs:2", "public static legacy_state"],
            ["kits/sample/src/shape.rs:3", "public field legacy_len"],
            ["kits/sample/src/shape.rs:4", "public re-export legacy_alias, legacy_unchanged"],
        ])

    def test_nested_self_reexports_check_the_exposed_binding(self):
        errors = []
        path = "crates/sample/src/lib.rs"
        check_boundaries.check_legacy_rust_symbols({check_boundaries.ROOT / path: """\
pub use api::legacy::{self};
pub(crate) use api::{outer::{r#legacy_old::{self, item}, current::{self as r#legacy_alias}}};
pub use api::legacy::{self as current, legacy_hidden as visible};
pub use api::{legacy::{item}, current::{self}, legacy_old as _};
use api::legacy::{self};
"""}, errors)
        self.assertEqual(errors, [
            f"{path}:1: pre-release legacy Rust symbol public re-export legacy",
            f"{path}:2: pre-release legacy Rust symbol public re-export legacy_old, legacy_alias",
        ])

    def test_literals_comments_external_names_and_non_production_roots_pass(self):
        root = check_boundaries.ROOT
        errors = []
        check_boundaries.check_legacy_rust_symbols({
            root / "crates/sample/src/lib.rs": r'''
// struct LegacyRemoved;
/* mod legacy_comment; /* fn legacy_nested() {} */ */
const LABEL: &str = r#"pub type legacy_gone = LegacyOther;"#;
extern crate legacy_api;
use legacy_api::{LegacyThing, legacy_read};
unsafe extern "C" { pub fn legacy_foreign(); pub static legacy_foreign_flag: bool; }
pub use legacy_api::legacy_decode as decode;
pub fn transform(data: legacy_api::LegacyData) {
    let legacy_flag = legacy_api::legacy_read(data);
}
''',
            root / "crates/sample/tests/main.rs": "fn legacy_corpus() {}",
            root / "kits/sample/examples/demo.rs": "mod legacy_example {}",
            root / "kits/sample/tests/support/src/lib.rs": "struct LegacyProbe;",
            root / "ffi/sample/src/lib.rs": "struct LegacyWire;",
        }, errors)
        self.assertEqual(errors, [])

    def test_test_only_modules_and_files_are_excluded_but_shared_modules_are_checked(self):
        src = check_boundaries.ROOT / "kits/sample/src"
        errors = []
        check_boundaries.check_legacy_rust_symbols({
            src / "lib.rs": '''\
#[cfg(test)] mod legacy_inline { pub enum LegacyTest { Sample } }
#[cfg(all(test, unix))] mod legacy_fixture;
#[cfg(test)] #[path = "shared.rs"] mod legacy_test_import;
#[path = "shared.rs"] mod live;
#[cfg(any(test, feature = "live"))] fn legacy_enabled() {}
#[test] fn legacy_test() {}
fn live() { #[cfg(test)] { fn legacy_probe() {} } }
#[cfg(test)] impl<T, U> Type<T, U> { fn legacy_helper() {} }
''',
            src / "legacy_fixture.rs": "pub struct LegacyFixture; mod nested;",
            src / "legacy_fixture/nested.rs": "const LEGACY_TEST: bool = false;",
            src / "test_data.rs": "#![cfg(test)]\nfn legacy_data() {}",
            src / "shared.rs": "fn legacy_shared() {}",
        }, errors)
        self.assertEqual([error.split(": pre-release")[0] for error in errors], [
            "kits/sample/src/lib.rs:5", "kits/sample/src/shared.rs:1",
        ])

    def test_opentype_exception_is_private_and_specific_to_the_helper(self):
        src = check_boundaries.ROOT / "crates/fret-core/src/text/cache/numeric"
        kerning = "fn legacy_kern_is_zero(table: Table<'_>, ids: &[u16]) -> Option<()> { None }"
        errors = []
        check_boundaries.check_legacy_rust_symbols({
            src / "font_proof.rs": f"{kerning}\nfn legacy_other() {{}}",
            src / "other.rs": kerning,
        }, errors)
        self.assertEqual([error.split(": pre-release")[0] for error in errors], [
            "crates/fret-core/src/text/cache/numeric/font_proof.rs:2",
            "crates/fret-core/src/text/cache/numeric/other.rs:1",
        ])
        errors = []
        check_boundaries.check_legacy_rust_symbols({src / "font_proof.rs": f"pub(crate) {kerning}"}, errors)
        self.assertEqual(len(errors), 1, errors)

    def test_type_qualifiers_are_not_legacy_declarations(self):
        errors = []
        path = "crates/sample/src/lib.rs"
        check_boundaries.check_legacy_rust_symbols({check_boundaries.ROOT / path: """\
type Borrow = &'static legacy_api::Handle;
type Raw = *const legacy_api::Handle;
mod a { static LEGACY: u8 = 0; }
mod b { const LEGACY: u8 = 0; }
"""}, errors)
        self.assertEqual(errors, [
            f"{path}:3: pre-release legacy Rust symbol static LEGACY",
            f"{path}:4: pre-release legacy Rust symbol const LEGACY",
        ])

    def test_exported_legacy_macro_rules_respect_attributes_comments_and_cfg_test(self):
        root = check_boundaries.ROOT
        errors = []
        check_boundaries.check_legacy_rust_symbols({
            root / "crates/sample/src/lib.rs": '''\
#[macro_export]
macro_rules! legacy_direct { () => {}; }

#[doc(hidden)]
/* attribute ordering and comments */
#[macro_export]
#[doc = "helper"]
macro_rules! /* spaced */ r#legacy_ordered { () => {}; }

#[cfg_attr(feature = "compat", macro_export)]
macro_rules! legacy_cfg_exported { () => {}; }

#[cfg(test)]
#[macro_export]
macro_rules! legacy_test_only { () => {}; }

#[cfg_attr(test, macro_export)]
macro_rules! legacy_cfg_test_only { () => {}; }

#[macro_export]
macro_rules! ok_macro { () => {}; }

macro_rules! legacy_private { () => {}; }
''',
        }, errors)
        self.assertEqual([error.split(": pre-release legacy Rust symbol ") for error in errors], [
            ["crates/sample/src/lib.rs:2", "exported macro legacy_direct"],
            ["crates/sample/src/lib.rs:8", "exported macro legacy_ordered"],
            ["crates/sample/src/lib.rs:11", "exported macro legacy_cfg_exported"],
        ])


class HostImeBoundaryTests(unittest.TestCase):
    shell = check_boundaries.ROOT / "crates/fret-host/src/shell"

    def test_dual_track_names_in_production_only(self):
        for name in ("SessionDocRevision", "CustomImeSnapshot", "take_custom_ime_discard",
                     "custom_tsf_input", "reconcile_custom", "commit_custom_imm32",
                     "WindowsImeInput", "WindowsEdit", "TsfDocument", "TsfEdit"):
            with self.subTest(name=name):
                errors = []
                check_boundaries.check_host_ime_sources({
                    self.shell / "window/ime.rs": f"type Removed = r#{name};",
                    self.shell / "window/ime_testbed/nested.rs": f"pub(crate) mod {name} {{}}",
                    self.shell / "window/ime/windows.rs": f"fn route() {{ adapter.{name}(); }}",
                    self.shell / "driver/mod.rs": "#[cfg(test)] mod fixture;",
                    self.shell / "driver/fixture.rs": f"struct {name};",
                    self.shell / "driver/input/mod.rs": f'''// {name}
const S: &str = r#"{name}"#;
#[cfg(all(test, unix))] mod tests {{ fn {name}() {{}} }}
fn {name}_other() {{}}
#[cfg(any(test, windows))] fn {name}() {{}}
''',
                    self.shell / "input.rs": f"fn {name}() {{}}",
                }, errors)
                self.assertEqual(errors, [
                    f"crates/fret-host/src/shell/{location}: dual-track IME identifier {name}" for location in
                    ("driver/input/mod.rs:5", "window/ime/windows.rs:1", "window/ime.rs:1",
                     "window/ime_testbed/nested.rs:1")
                ])

    def test_removed_ime_identifiers_are_banned_in_each_adapter_and_text_contract(self):
        paths = (
            "crates/fret-core/src/text/target.rs",
            "crates/fret-host/src/shell/driver/input/surface_dispatch.rs",
            "crates/fret-host/src/shell/mod.rs",
            "crates/fret-host/src/shell/window/ime/macos.rs",
            "crates/fret-host/src/shell/window/ime.rs",
            "crates/fret-host/src/text_surface.rs",
            "kits/fret-editor/src/target.rs",
            "platform/fret-platform-linux/src/lib.rs",
            "platform/fret-platform-macos/src/store.rs",
            "platform/fret-platform-windows/src/ime/mod.rs",
        )
        for name in ("TextInputCommitReceipt", "ExpectedCommit", "ExpectedDelete", "WindowsEdit",
                     "TsfDocument", "Reconciliation", "restored_tsf_baseline", "EditReceipt",
                     "ITextStoreACP", "rebase_typing", "has_linked_targets"):
            with self.subTest(name=name):
                errors = []
                check_boundaries.check_host_ime_sources({
                    check_boundaries.ROOT / path: f"// {name}\ntype Removed = r#{name};"
                    for path in paths
                }, errors)
                self.assertEqual(errors, [
                    f"{path}:2: dual-track IME identifier {name}" for path in paths
                ])

    def test_windows_platform_bans_dual_track_names_across_module_layouts(self):
        for module in ("lib.rs", "windows.rs", "ime.rs", "ime/mod.rs", "fs.rs"):
            path = f"platform/fret-platform-windows/src/{module}"
            for name in ("EditReceipt", "Reconciliation", "ITextStoreACP"):
                with self.subTest(module=module, name=name):
                    errors = []
                    check_boundaries.check_host_ime_sources({
                        check_boundaries.ROOT / path: f"type Removed = {name};",
                    }, errors)
                    exempt = module == "fs.rs" and name != "ITextStoreACP"
                    self.assertEqual(errors, [] if exempt else [
                        f"{path}:1: dual-track IME identifier {name}"
                    ])

    def test_edit_receipt_is_legal_outside_ime_and_only_exact_identifiers_match(self):
        root = check_boundaries.ROOT
        errors = []
        check_boundaries.check_host_ime_sources({
            root / "crates/fret-inspector/src/transaction.rs": "pub struct EditReceipt;",
            root / "crates/fret-core/src/input/edits.rs": "type Receipt = EditReceipt;",
            root / "crates/fret-core/src/textual/mod.rs": "struct EditReceipt;",
            root / "platform/other/src/lib.rs": "struct EditReceipt;",
            root / "platform/fret-platform-windows/src/fs.rs": "struct EditReceipt; enum Reconciliation {}",
            self.shell / "window/mod.rs": "struct EditReceipt;",
            self.shell / "driver_extra/mod.rs": "struct EditReceipt;",
            self.shell / "window/ime.rs": 'type Ok = TextEditReceipt; const S: &str = "EditReceipt";',
            root / "platform/fret-platform-macos/src/lib.rs": "#[cfg(test)] mod fixture;",
            root / "platform/fret-platform-macos/src/fixture.rs": "struct EditReceipt;",
        }, errors)
        self.assertEqual(errors, [])

    def test_grouped_ime_calls_after_comparison_and_raw_macros(self):
        errors = []
        check_boundaries.check_host_ime_sources({self.shell / "window/ime.rs": """\
fn run() {
    let _ = n > (UiTree::text_edit)(&tree, id);
    let _ = n > (((UiTree::r#text_edit)))(&tree, id);
    wrap::<Vec<T>>(((UiTree::text_edit)))();
    r#match!((UiTree::text_edit))();
    r#return(UiTree::text_edit)();
    if !((UiTree::text_edit))(&tree, id) {}
}
"""}, errors)
        self.assertEqual(errors, [
            f"crates/fret-host/src/shell/window/ime.rs:{line}: "
            "route text_edit through the builtin text target in builtin.rs"
            for line in (2, 3, 7)
        ])

    def test_grouped_calls_after_arm_and_negation(self):
        errors = []
        check_boundaries.check_host_ime_sources({self.shell / "window/ime.rs": """\
fn run() {
    match mode { _ => (UiTree::commit_ime_text)(&mut tree) }
    if !(UiTree::commit_ime_text)(&mut tree) {}
    wrap!(UiTree::commit_ime_text)();
    wrap::<Vec<T>>(UiTree::commit_ime_text)();
    if !wrap!(UiTree::commit_ime_text)() {}
}
"""}, errors)
        self.assertEqual(errors, [
            f"crates/fret-host/src/shell/window/ime.rs:{line}: "
            "route commit_ime_text through the builtin text target in builtin.rs"
            for line in (2, 3)
        ])

    def test_builtin_methods_and_qualified_calls_only_in_adapter(self):
        ime = self.shell / "window/ime"
        for api in ("text_edit", "replace_text_in_range_utf16", "replace_and_select_utf16", "discard_text_preedit",
                    "set_marked_text_utf16", "replace_and_select_ime_utf16", "set_text_selection_utf16",
                    "resume_text_ime", "delete_surrounding_ime", "finish_ime_key_sequence", "commit_ime_text"):
            with self.subTest(api=api):
                errors = []
                source = f'''fn run() {{ tree. /* gap */ r#{api}(); UiTree::{api}(&tree); tree.{api}::<T>(); }}
fn grouped() {{ (UiTree::{api})(&tree); ((crate::UiTree::r#{api}))(&tree); }}
fn values() {{ let _ = (UiTree::{api}); let _ = UiTree::{api}::<T>; wrap(UiTree::{api})(); wrap::<T>(UiTree::{api})(); }}
fn fields() {{ let _ = flags.{api}; let _ = flags.r#{api}.is_some(); let _ = UiTree::{api}; }}
#[cfg(test)] mod tests {{ fn read() {{ tree.{api}(); }} }}
#[test] fn example() {{ tree.{api}(); }}
fn {api}_helper() {{ let label = "tree.{api}()"; /* tree.{api}() */ }}
'''
                paths = [ime / f"{name}.rs" for name in
                         ("desktop", "macos", "windows", "linux", "builtin", "windows/helper", "new")]
                paths.append(ime.with_suffix(".rs"))
                check_boundaries.check_host_ime_sources({path: source for path in paths}, errors)
                self.assertEqual(errors, [
                    f"{path.relative_to(check_boundaries.ROOT).as_posix()}:{line}: "
                    f"route {api} through the builtin text target in builtin.rs"
                    for path in sorted(paths) if path != ime / "builtin.rs"
                    for line in (1, 1, 1, 2, 2)
                ])


class HostConcurrencyBoundaryTests(unittest.TestCase):
    src = check_boundaries.ROOT / "crates/fret-host/src"

    def diagnostics(self, source):
        errors = []
        check_boundaries.check_host_concurrency_hygiene({self.src / "worker.rs": source}, errors)
        return [error.removeprefix("crates/fret-host/src/worker.rs:") for error in errors]

    def test_platform_adapters_reject_blocking_drop_and_discarded_poison(self):
        for adapter in ("windows", "linux", "macos", "future"):
            path = f"platform/fret-platform-{adapter}/src/clipboard/worker.rs"
            errors = []
            check_boundaries.check_host_concurrency_hygiene({check_boundaries.ROOT / path: (
                "impl Drop for Worker { fn drop(&mut self) { self.thread.join(); } }\n"
                "fn read() { state.lock().ok(); }\n"
                "#[cfg(test)] fn fixture() { state.lock().ok(); }"
            )}, errors)
            self.assertEqual(len(errors), 2, errors)
            self.assertIn(f"{path}:1: blocking join()", errors[0])
            self.assertIn(f"{path}:2: .lock().ok()", errors[1])

    def test_direct_and_qualified_joins_inside_drop_are_rejected(self):
        errors = self.diagnostics('''\
impl<T> ::core::ops::Drop for Worker<T> where T: Clone {
    fn drop(&mut self) {
        if let Some(worker) = self.handle.take() {
            if worker.is_finished() { worker. /* poll first */ join(); }
        }
        std::thread::JoinHandle::join(other);
    }
}
impl Drop for Runner {
    fn drop(&mut self) {
        task
            .join(/* no args */);
    }
}
''')
        self.assertEqual([error.split(": ")[0] for error in errors], ["4", "6", "12"])
        self.assertTrue(all("blocking join() in Drop" in error for error in errors))

    def test_join_outside_drop_safe_shutdown_and_unrelated_calls_pass(self):
        errors = self.diagnostics(r'''
fn reap(worker: JoinHandle<()>) { let _ = worker.join(); }
impl Drop for Worker {
    fn drop(&mut self) {
        join_worker(self.worker.take().unwrap());
        let path = self.path.join("child");
        let label = ["a", "b"].join(" ");
        let example = r#"self.worker.join()"#;
        // self.worker.join();
    }
}
impl Worker { fn drop(&mut self) { other.join(); } }
impl service::Drop for Worker { fn drop(&mut self) { other.join(); } }
''')
        self.assertEqual(errors, [])

    def test_silent_poison_conversion_is_rejected_for_mutex_and_rwlock(self):
        errors = self.diagnostics('''\
fn update() {
    let first = state . lock(/* comment */) . ok()?;
    let next = state
        . r#read()
        .ok()?;
    if let Some(mut snapshot) = state.write().ok() { snapshot.clear(); }
    let before = std::sync::RwLock::read(&state).ok()?;
    let after = Mutex::lock(&state).ok();
}
''')
        self.assertEqual([error.split(" discards")[0] for error in errors], [
            "2: .lock().ok()", "4: .read().ok()", "6: .write().ok()", "7: .read().ok()", "8: .lock().ok()",
        ])
        self.assertTrue(all("handle PoisonError explicitly or propagate it" in error for error in errors))

    def test_explicit_poison_handling_and_unrelated_result_conversions_pass(self):
        errors = self.diagnostics(r'''
fn update() {
    let guard = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = state.read()?;
    let after = match state.write() { Ok(value) => value, Err(error) => return Err(error) };
    let count = reader.read(&mut buffer).ok();
    let written = writer.write(&buffer).ok();
    let sample = "state.lock().ok()";
    let raw = r#"state.read().ok()"#;
    /* state.write().ok() /* state.lock().ok() */ */
}
''')
        self.assertEqual(errors, [])

    def test_host_checks_skip_test_only_code_and_other_crates(self):
        errors = []
        check_boundaries.check_host_concurrency_hygiene({
            self.src / "lib.rs": '''\
#[cfg(test)] mod tests;
#[cfg(test)] mod inline { impl Drop for Runner { fn drop(&mut self) { task.join(); } } }
#[cfg(test)] impl Drop for Fake { fn drop(&mut self) { task.join(); } }
#[test] fn test_poison() { lock.lock().ok(); }
fn update() { #[cfg(test)] { state.read().ok(); } }
#[cfg(any(test, windows))] fn also_production() { state.write().ok(); }
#[cfg(test)] impl<T, U> Drop for Fixture<T, U> { fn drop(&mut self) { task.join(); } }
''',
            self.src / "tests.rs": "fn test_poison() { lock.lock().ok(); }",
            self.src / "test_data.rs": "#![cfg(test)]\nfn test_poison() { lock.lock().ok(); }",
            check_boundaries.ROOT / "crates/other/src/lib.rs": "fn update() { state.read().ok(); }",
        }, errors)
        self.assertEqual([error.split(" discards")[0] for error in errors], [
            "crates/fret-host/src/lib.rs:6: .write().ok()",
        ])

    def test_popout_read_ok_is_rejected_without_exemptions(self):
        popout = '''\
impl LivePopoutTitlebar {
    pub(in crate::session) fn current(&self) -> Option<PopoutTitlebar> {
        self.0.read().ok()?.as_ref().map(|v| v.bar.clone())
    }
    fn another_read(&self) { self.0.read().ok(); }
}
'''
        errors = []
        check_boundaries.check_host_concurrency_hygiene({
            self.src / "shell/window/popout.rs": popout,
            self.src / "other.rs": popout,
        }, errors)
        self.assertEqual([error.split(" discards")[0] for error in errors], [
            "crates/fret-host/src/other.rs:3: .read().ok()",
            "crates/fret-host/src/other.rs:5: .read().ok()",
            "crates/fret-host/src/shell/window/popout.rs:3: .read().ok()",
            "crates/fret-host/src/shell/window/popout.rs:5: .read().ok()",
        ])

    def test_drop_trait_aliases_reject_blocking_join_and_ignore_non_std_drop(self):
        errors = self.diagnostics('''\
use std::ops::Drop as Cleanup;
use ::core::ops::{self as core_ops, Drop as Finalize};

impl Cleanup for Worker {
    fn drop(&mut self) { self.handle.join(); }
}
impl core_ops::Drop for Runner {
    fn drop(&mut self) { std::thread::JoinHandle::join(other); }
}
impl Finalize for Helper {
    fn drop(&mut self) { task.join(); }
}

mod isolated {
    use service::Drop as Cleanup;
    impl Cleanup for FakeWorker {
        fn drop(&mut self) { self.handle.join(); }
    }
}

mod inherited {
    use super::Cleanup;
    impl Cleanup for NestedWorker {
        fn drop(&mut self) { self.handle.join(); }
    }
}
''')
        self.assertEqual([error.split(": ")[0] for error in errors], ["5", "8", "11", "24"])
        self.assertTrue(all("blocking join() in Drop" in error for error in errors))

    def test_lock_grouping_after_comparison_and_raw_macros(self):
        errors = self.diagnostics("""\
fn run() {
    let _ = n > ((m.lock())).ok();
    r#match!(m.lock()).ok();
    r#return!(((m.lock()))).ok();
    wrap::<Vec<T>>((m.lock())).ok();
    wrap::<fn() -> Vec<T>>((m.lock())).ok();
    if !((m.lock())).ok().is_some() {}
    match n { _ => ((m.lock())).ok() }
}
""")
        self.assertEqual(errors, [
            f"{line}: .lock().ok() discards lock poison; handle PoisonError explicitly or propagate it"
            for line in (2, 7, 8)
        ])

    def test_parenthesized_lock_ok_chains_are_rejected_without_flagging_calls_or_tuples(self):
        errors = self.diagnostics('''\
fn update() {
    let a = (state.lock()).ok();
    let b = ((state.read())).ok()?;
    let c = (Mutex::lock(&state)).ok();
    if (state.write()).ok().is_some() {}
    let ok_call = wrap(state.lock()).ok();
    let ok_some = Some(state.read()).ok();
    let ok_tuple = (state.lock(),).ok();
    let ok_pair = (1, state.lock()).ok();
    let ok_nested = wrap((state.lock())).ok();
}
''')
        self.assertEqual([error.split(" discards")[0] for error in errors], [
            "2: .lock().ok()", "3: .read().ok()", "4: .lock().ok()", "5: .write().ok()",
        ])


class GpuDebugLabelTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))

    def write(self, relative, source):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")

    def test_static_labels_guards_and_paired_groups(self):
        self.write("crates/fret-wgpu/src/debug_labels.rs", r'''
pub fn guard_push_pop(encoder: &mut wgpu::CommandEncoder, label: &'static str) {
    encoder.push_debug_group(label);
    encoder.pop_debug_group();
}
''')
        self.write("crates/fret-wgpu/src/lib.rs", r'''
fn frame(kind: Kind, view_label: &'static str) {
    let desc = wgpu::CommandEncoderDescriptor { label: Some(LABEL) };
    let mut encoder = device.create_command_encoder(&desc);
    let mut group = EncoderDebugGroup::new(&mut encoder, GROUP);
    let _ = group.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(r#"fret.wgpu.main.pass"#),
        ..Default::default()
    });
    let _ = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(match kind {
            Kind::A => debug_labels::BIND_GROUP_FRAME,
            Kind::B => view_label,
        }),
    });
    group.insert_debug_marker(MARKER);
    let source = format!("label: None");
    let _ = Widget { label: None };
}
''')
        self.assertEqual(check_boundaries.check_gpu_debug_labels(self.root), [])

    def test_comments_strings_and_test_only_modules_are_ignored(self):
        invalid = "fn fake() { device.create_command_encoder(&Default::default()); }"
        root = "crates/fret-host/src"
        self.write(f"{root}/lib.rs", f'''
// {invalid}
/* {invalid} */
const SOURCE: &str = r#"{invalid}"#;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "backend-wgpu"))]
mod inline {{ {invalid} }}
#[test]
{invalid}
''')
        self.write(f"{root}/tests.rs", f'#[path = "shared_fixture.rs"]\nmod shared_fixture;\n{invalid}')
        for path in ("fixture.rs", "shared_fixture.rs", "test_support_gpu.rs", "test_support/gpu.rs"):
            self.write(f"{root}/{path}", invalid)
        self.write("crates/fret-render/src/lib.rs", invalid)
        self.assertEqual(check_boundaries.check_gpu_debug_labels(self.root), [])

    def test_missing_invalid_and_dynamic_labels_are_rejected(self):
        cases = [
            ("None", 'wgpu::BufferDescriptor { label: None }'),
            ("missing explicit", 'wgpu::TextureViewDescriptor { ..Default::default() }'),
            ("Fret bad prose", 'wgpu::RenderPassDescriptor { label: Some("Fret bad prose") }'),
            ("fret.wgpu..view", 'wgpu::TextureViewDescriptor { label: Some(r"fret.wgpu..view") }'),
            ("format!()", 'wgpu::ShaderModuleDescriptor { label: Some(&format!("fret.wgpu.{name}")) }'),
            ("dynamic expression", 'wgpu::BufferDescriptor { label: Some(make_label()) }'),
            ("dynamic expression", 'wgpu::BufferDescriptor { label: Some(name.as_str()) }'),
            ("borrowing a local", 'wgpu::BufferDescriptor { label: Some(&dynamic_label) }'),
            ("Some(<static GPU label>)", 'wgpu::BufferDescriptor { label: make_label_opt() }'),
            ("dynamic expression", 'wgpu::BufferDescriptor { label: Some(match k { true => make_label(), false => "fret.wgpu.ok" }) }'),
        ]
        for expected, expr in cases:
            with self.subTest(expr=expr):
                self.write("crates/fret-wgpu/src/lib.rs", f"fn allocate() {{ let _ = {expr}; }}")
                errors = check_boundaries.check_gpu_debug_labels(self.root)
                self.assertEqual(len(errors), 1, errors)
                self.assertIn(expected, errors[0])

    def test_default_descriptors_are_rejected_in_every_gpu_creation_api(self):
        source = "crates/fret-host/src/shell/redraw.rs"
        for name, descriptor in check_boundaries.GPU_DESCRIPTOR_CREATORS.items():
            for value in ("Default::default()", f"wgpu::{descriptor}::default()"):
                with self.subTest(name=name, value=value):
                    prefix = "queue, " if name == "create_texture_with_data" else ""
                    self.write(source, f"fn create() {{ gpu.{name}({prefix}&{value},); }}")
                    [error] = check_boundaries.check_gpu_debug_labels(self.root)
                    self.assertIn(f"{source}:1: {name}: default descriptor", error)

    def test_local_default_descriptors_are_rejected(self):
        source = "crates/fret-wgpu/src/lib.rs"
        cases = [
            (
                "BufferDescriptor: default descriptor",
                "fn create() { let desc = wgpu::BufferDescriptor::default(); device.create_buffer(&desc); }",
            ),
            (
                "create_buffer: default descriptor bound to 'desc'",
                "fn create() { let desc = Default::default(); device.create_buffer(&desc); }",
            ),
            (
                "create_command_encoder: default descriptor bound to 'desc'",
                "fn create() { let desc: wgpu::CommandEncoderDescriptor = Default::default(); device.create_command_encoder(&desc); }",
            ),
        ]
        for expected, body in cases:
            with self.subTest(body=body):
                self.write(source, body)
                [error] = check_boundaries.check_gpu_debug_labels(self.root)
                self.assertIn(expected, error)

    def test_raw_debug_groups_are_banned_outside_debug_labels_and_must_stay_paired_inside(self):
        bevy_source = "bridges/fret-bevy/src/lib.rs"
        self.write(bevy_source, '''#[cfg(any(test, feature = "gpu"))]
fn record() {
    pass.push_debug_group(&format!("fret.bevy.{}", view));
    pass.insert_debug_marker(&format!("fret.bevy.{}", view));
    pass.push_debug_group("fret.bevy.view");
    pass.pop_debug_group();
}
''')
        errors = check_boundaries.check_gpu_debug_labels(self.root)
        self.assertEqual(len(errors), 5, errors)
        self.assertIn("push_debug_group: use a static GPU label instead of format!()", errors[0])
        self.assertIn("use EncoderDebugGroup or RenderPassDebugGroup instead of raw push_debug_group", errors[1])
        self.assertIn("insert_debug_marker: use a static GPU label instead of format!()", errors[2])
        self.assertIn("use EncoderDebugGroup or RenderPassDebugGroup instead of raw push_debug_group", errors[3])
        self.assertIn("use EncoderDebugGroup or RenderPassDebugGroup instead of raw pop_debug_group", errors[4])

        self.write(bevy_source, "fn ok() {}\n")
        self.write(
            "crates/fret-wgpu/src/debug_labels.rs",
            'pub fn leak(pass: &mut wgpu::RenderPass) { pass.push_debug_group("fret.wgpu.leak"); }\n',
        )
        [error] = check_boundaries.check_gpu_debug_labels(self.root)
        self.assertIn("unbalanced push_debug_group/pop_debug_group", error)

    def test_flagship_examples_are_scanned_for_gpu_debug_label_hygiene(self):
        for example in ("live_hud", "phantom_hud", "three_kingdoms_menu"):
            path = f"crates/fret-host/examples/{example}/gpu.rs"
            with self.subTest(example=example):
                self.write(path, 'fn draw() { let _ = wgpu::BufferDescriptor { label: None }; }\n')
                errors = check_boundaries.check_gpu_debug_labels(self.root)
                self.assertTrue(
                    any(path in err and "label: None" in err for err in errors),
                    errors,
                )
                self.write(path, 'fn draw() { let _ = wgpu::BufferDescriptor { label: Some("fret.example.buf") }; }\n')

    def test_legacy_prose_labels_are_rejected_everywhere(self):
        source = 'fn make() { let _ = wgpu::BindGroupDescriptor { label: Some("Fret frame binding") }; }'
        self.write("crates/fret-wgpu/src/renderer/resources.rs", source)
        self.write("crates/fret-wgpu/src/lib.rs", source)
        errors = check_boundaries.check_gpu_debug_labels(self.root)
        self.assertEqual(len(errors), 2, errors)
        self.assertTrue(all("noncanonical GPU label 'Fret frame binding'" in err for err in errors))


class SourcePackagingTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.enterContext(patch.object(check_boundaries, "ROOT", self.root))

    def write(self, name, contents):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents, encoding="utf-8")

    def test_packaging_checks_case_distinct_siblings(self):
        self.write("crates/sample/Cargo.toml", "[package]\nname = 'sample'\n")
        directory = self.root / "crates/sample/src"
        # Simulate a case-sensitive directory even on a case-insensitive volume.
        sources = {"Thing.rs": "mod clean;", "thing.rs": 'include!("../../outside.rs");'}
        files = check_boundaries.SourceFiles()
        errors = []
        with (
            patch.object(Path, "rglob", return_value=[directory / name for name in sources]),
            patch.object(Path, "read_text", autospec=True, side_effect=lambda path, **_: sources[path.name]),
        ):
            check_boundaries.check_src_packaging(errors, files)
        self.assertEqual({p.name: text for p, text in files.rust_sources(directory).items()}, sources)
        self.assertEqual(errors, [
            "crates/sample/src/thing.rs:1: packaging input '../../outside.rs' escapes the crate root",
        ])

    def test_package_root_and_exclusions_apply_to_every_publishable_family(self):
        families = ("crates", "kits", "ffi", "bridges", "platform")
        for family in families:
            self.write(f"{family}/sample/Cargo.toml", """[package]
name = 'sample'
exclude = ['/tests/', '/examples/', 'scratch/']
""")
            self.write(f"{family}/sample/src/lib.rs", r'''#![doc = include_str!("../README.md")]
#[path = "local.rs"] mod local;
#[cfg(test)]
#[path = "../tests/fixture.rs"] mod fixture;
#[cfg_attr(unix, path = "../../sibling.rs")] mod external;
include!("../examples/source.rs");
include_str!(r#"../../outside.txt"#);
include_bytes!("../scratch/input.bin");
include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/input.bin"));
include_bytes!(concat!(env!("OUT_DIR"), "/generated.bin"));
include_bytes!(concat!(env!("OUT_DIR"), "/../outside.bin"));
let sample = "include!(\"../../commented.rs\")";
// include!("../../commented.rs");
''')
        self.write("crates/local/Cargo.toml", "[package]\nname = 'local'\npublish = false\n")
        self.write("crates/local/src/lib.rs", 'include!("../../private.rs");')
        errors = []
        check_boundaries.check_src_packaging(errors)
        self.assertCountEqual(
            [(error.split(":")[0], int(error.split(":")[1])) for error in errors],
            [(f"{family}/sample/src/lib.rs", line)
             for family in families
             for line in (4, 5, 6, 7, 8, 9, 11)],
        )
        self.assertEqual(sum("escapes the crate root" in error for error in errors), 2 * len(families))
        self.assertEqual(sum("enters an excluded path" in error for error in errors), 4 * len(families))

    def test_inline_module_paths_resolve_in_the_modules_directory(self):
        self.write("crates/sample/Cargo.toml", "[package]\nname = 'sample'\nexclude = ['/examples/']\n")
        self.write("crates/sample/src/lib.rs", '''mod inline {
    #[path = "../../examples/example.rs"] mod excluded;
    #[path = "../../README.md"] mod internal;
    include_str!("../README.md");
}
''')
        errors = []
        check_boundaries.check_src_packaging(errors)
        self.assertEqual(len(errors), 1)
        self.assertIn("src/lib.rs:2", errors[0])
        self.assertIn("enters an excluded path", errors[0])

    def test_cargo_patterns_distinguish_segments_roots_directories_and_negation(self):
        match = check_boundaries.package_path_matches
        for name, pattern, expected in [
            ("tests/a.rs", "/tests/**/*.rs", True),
            ("tests/deep/a.rs", "/tests/**/*.rs", True),
            ("tests/deep/a.rs", "/tests/*.rs", False),
            ("tests/a.rs", "/tests/*.rs", True),
            ("other/tests/a.rs", "/tests/", False),
            ("tests/a.rs", "/tests/", True),
            ("tests", "/tests/", False),
            ("other/tests/a.rs", "tests/", True),
            ("other/tests/a.rs", "/tests", False),
        ]:
            self.assertEqual(match(Path(name), [pattern]), expected, (name, pattern))
        self.assertTrue(match(Path("tests"), ["/tests/"], directory=True))
        self.assertFalse(match(Path("tests/deep/keep.rs"), ["/tests/**/*.rs", "!/tests/**/keep.rs"]))

    def test_include_overrides_exclude_and_matches_cargo_package_listing(self):
        self.write("crates/sample/Cargo.toml", """[package]
name = 'sample'
version = '0.1.0'
include = ['/src/', '/tests/**/*.rs', '!/tests/deep/ignored.rs']
exclude = ['/tests/']
""")
        self.write("crates/sample/src/lib.rs", """include_str!("../tests/top.rs");
include_str!("../tests/deep/keep.rs");
include_str!("../tests/deep/ignored.rs");
include_str!("../tests/data.bin");
""")
        for file in ("top.rs", "deep/keep.rs", "deep/ignored.rs", "data.bin"):
            self.write(f"crates/sample/tests/{file}", "")
        cargo = subprocess.run(["cargo", "package", "--list", "--offline", "--allow-dirty"],
                               cwd=self.root / "crates/sample", check=True, capture_output=True, text=True)
        packaged = cargo.stdout.replace("\\", "/").splitlines()
        self.assertIn("tests/top.rs", packaged)
        self.assertIn("tests/deep/keep.rs", packaged)
        self.assertNotIn("tests/deep/ignored.rs", packaged)
        self.assertNotIn("tests/data.bin", packaged)
        errors = []
        check_boundaries.check_src_packaging(errors)
        self.assertEqual([error.split(":")[1] for error in errors], ["3", "4"])

    def test_inline_override_sets_child_directory_and_conditional_is_reported(self):
        self.write("crates/sample/Cargo.toml", "[package]\nname = 'sample'\n")
        self.write("crates/sample/src/lib.rs", r'''#[path = r"."]
#[cfg(unix)]
pub(crate) mod outer {
    #[path = "../../outside.rs"] mod child;
}
#[cfg_attr(unix, path = ".")]
mod conditional { #[path = "child.rs"] mod child; }
''')
        errors = []
        check_boundaries.check_src_packaging(errors)
        self.assertEqual([error.split(":")[1] for error in errors], ["4", "7"])
        self.assertIn("escapes the crate root", errors[0])
        self.assertIn("cannot resolve packaging input statically", errors[1])

    def test_generated_inputs_need_one_separator_and_cannot_leave_out_dir(self):
        self.write("crates/sample/Cargo.toml", "[package]\nname = 'sample'\n")
        self.write("crates/sample/src/lib.rs", r'''include!(concat!(env!("OUT_DIR"), "/generated/file.rs"));
include!(concat!(env!("OUT_DIR"), "\\generated\\file.rs"));
include!(concat!(env!("OUT_DIR"), "sibling/file.rs"));
include!(concat!(env!("OUT_DIR"), "//outside/file.rs"));
include!(concat!(env!("OUT_DIR"), "/dir/../file.rs"));
include!(concat!(env!("OUT_DIR"), concat!("/", "file.rs")));
''')
        errors = []
        check_boundaries.check_src_packaging(errors)
        self.assertEqual([error.split(":")[1] for error in errors], ["3", "4", "5", "6"])


class ModulePathBoundaryTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.enterContext(patch.object(check_boundaries, "ROOT", self.root))

    def write(self, name, contents):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents, encoding="utf-8")

    def test_in_package_attributes_resolve_from_files_inline_modules_and_cargo_targets(self):
        self.write("crates/host/Cargo.toml", '''[package]
name = "host"
exclude = ["/examples/"]
[[test]]
name = "standalone"
path = "verify/run.rs"
''')
        self.write("crates/host/examples/editor/diagnostics.rs", r'''
// #[path = "../../../outside.rs"] mod example;
const EXAMPLE: &str = r#"#[path = "../../../outside.rs"] mod example;"#;
#[path = r"../../src/module.rs"] mod sibling;
#[cfg_attr(unix, path = "..\\..\\src\\unix.rs")] mod platform;
#[cfg(path = "../../../predicate.rs")] fn predicate() {}
include_str!("../../../shared-document.md");
''')
        self.write("crates/host/verify/run.rs", '''mod inline {
    #[path = "../../src/module.rs"] mod sibling;
}
''')
        self.write("crates/host/src/module.rs", '''mod inline {
    #[path = "../../src/local.rs"] mod local;
}
''')
        self.write("crates/host/src/ordinary.rs", '''mod inline {
    #[path = "../../../src/local.rs"] mod local;
}
''')
        errors = []
        check_boundaries.check_module_path_boundaries(errors)
        self.assertEqual(errors, [])

    def test_explicit_rs_module_also_checks_inline_paths_beside_the_file(self):
        self.write("crates/host/Cargo.toml", '[package]\nname = "host"\n')
        self.write("crates/host/src/lib.rs", '#[path = "module.rs"] mod sibling;\n')
        self.write("crates/host/src/module.rs", '''mod inline {
    #[path = "../../../src/local.rs"] mod local;
}
''')
        errors = []
        check_boundaries.check_module_path_boundaries(errors)
        self.assertEqual(errors, [
            "crates/host/src/module.rs:2: #[path] '../../../src/local.rs' escapes the Cargo package root",
        ])

    def test_recursive_non_rs_modules_deduplicate_aliases_and_cycles(self):
        self.write("crates/host/Cargo.toml", '[package]\nname = "host"\n')
        self.write("crates/host/src/lib.rs", '''#[path = "helper.inc"] mod helper;
#[path = "./helper.inc"] mod alias;
''')
        self.write("crates/host/src/helper.inc", '#[path = "nested"] mod nested;\n')
        self.write("crates/host/src/nested", '''#[path = "helper.inc"] mod cycle;
#[path = "../../outside.rs"] mod bad;
mod inline { #[path = "../../../outside.rs"] mod nested_bad; }
''')
        errors = []
        check_boundaries.check_module_path_boundaries(errors)
        self.assertEqual(errors, [
            "crates/host/src/nested:2: #[path] '../../outside.rs' escapes the Cargo package root",
            "crates/host/src/nested:3: #[path] '../../../outside.rs' escapes the Cargo package root",
        ])

    def test_cross_package_paths_fail_in_each_source_family(self):
        families = ("crates", "kits", "bridges", "ffi", "platform", "examples", "fuzz")
        for family in families:
            self.write(f"{family}/suite/Cargo.toml", '[package]\nname = "suite"\npublish = false\n')
            self.write(f"{family}/suite/tests/scenario.rs", r'''#[cfg(test)]
#[path = "../../other/src/fixture.rs"] mod other;
#[cfg_attr(path = "ignored", cfg_attr(windows, path = r#"..\..\other\src\fixture.rs"#))]
mod windows;
#[path = "..\x2f../other/src/fixture.rs"]
mod escaped;
''')
        errors = []
        check_boundaries.check_module_path_boundaries(errors)
        self.assertCountEqual(
            [(error.split(":")[0], int(error.split(":")[1])) for error in errors],
            [(f"{family}/suite/tests/scenario.rs", line) for family in families for line in (2, 3, 5)],
        )
        self.assertTrue(all("escapes the Cargo package root" in error for error in errors))

    def test_nested_package_has_its_own_boundary_and_inline_overrides_are_checked(self):
        for path in ("ffi/host", "ffi/host/tests/gpu"):
            self.write(f"{path}/Cargo.toml", '[package]\nname = "example"\n')
        self.write("ffi/host/tests/packet.rs", '#[path = "gpu/packet.rs"] mod wrong;\n')
        self.write("ffi/host/tests/gpu/packet.rs", '''#[cfg_attr(unix, path = ".")]
mod inline {
    #[path = "../support.rs"] mod parent;
}
''')
        errors = []
        check_boundaries.check_module_path_boundaries(errors)
        self.assertCountEqual(
            errors,
            ["ffi/host/tests/gpu/packet.rs:3: #[path] '../support.rs' escapes the Cargo package root",
             "ffi/host/tests/packet.rs:1: #[path] 'gpu/packet.rs' enters another Cargo package"],
        )


class CompiledAbiBoundaryTests(unittest.TestCase):
    def test_raw_syntax_kind_casts_are_rejected_in_emit(self):
        crates = check_boundaries.ROOT / "crates"
        source = '''use fret_syntax::SyntaxKind as K;
fn write(node: SyntaxNode, token: SyntaxToken, kind: K) {
    let _ = node.kind() /* cast */ as u16;
    let _ = (K::Property) as u16;
    let tag = token.kind();
    let _ = tag as u16;
    let _ = kind as u16;
    let _ = section.kind as u16;
    let _ = offset as u16;
    let _ = "SyntaxKind::Property as u16";
    // node.kind() as u16
}
'''
        errors = []
        check_boundaries.check_compiled_abi_sources({
            crates / "fret-compiler/src/emit.rs": "\nlet _ = SyntaxKind::Property as u16;",
            crates / "fret-compiler/src/emit/pools.rs": source,
            crates / "fret-compiler/src/hir_emit/records.rs": source,
            crates / "fret-compiler/src/hir/lower.rs": source,
            crates / "fret-compiler/src/fmt/layout.rs": source,
        }, errors)
        self.assertCountEqual([error.split(";", 1)[0] for error in errors], [
            "crates/fret-compiler/src/emit.rs:2: raw SyntaxKind as u16",
            *[
                f"crates/fret-compiler/src/{path}:{line}: raw SyntaxKind as u16"
                for path in ("emit/pools.rs", "hir_emit/records.rs", "hir/lower.rs")
                for line in (3, 4, 6, 7)
            ],
        ])

    def test_dag_modes_have_one_owner(self):
        crates = check_boundaries.ROOT / "crates"
        errors = []
        check_boundaries.check_compiled_abi_sources({
            crates / "fret-loader/src/expr_dag.rs": "pub const COLOR_MIX: u16 = 4;",
            crates / "fret-compiler/src/emit/dag.rs": '''pub(crate) const ARITH_ADD: u16 = 0;
pub(crate) const ARITH_AND: u16 = 11;
pub(crate) const COLOR_MIX: u8 = 4;
''',
            crates / "fret-data/src/runtime/bundle/dag/operators.rs": '''
const COLOR_WITH_ALPHA: u16 = 1;
const GRADIENT_CONIC: /* mode */ u16 = 2;
const SIZE_FIT_CONTENT: u16 = 3;
''',
            crates / "fret-data/src/runtime/vm/scalar.rs": '''
const ADD: u16 = 0;
const NEG: u16 = 5;
const LENGTH_TO_TRACK: u16 = 27;
const INVERSE_LERP: u16 = 29;
const REMAP: u16 = 30;
const ARITH_SIZE_BASE: u16 = 32;
const SIZE_FR: u16 = 0;
const ARITH_SIZE_END: u16 = ARITH_SIZE_BASE + SIZE_REPEAT;
const COLOR_SRGBA: u16 = 3;
const SIZE_LIMITS: [f64; 2] = [0.25, 2.0];
const MAX: f64 = 100.0;
const RATIO: u8 = 1 << 1;
const SOURCE: &str = "const SIZE_FR: u16 = 0; const ADD: u16 = 0;";
// const ARITH_ADD: u16 = 0; const NEG: u16 = 5;
use fret_loader::expr_dag::SIZE_REPEAT;
''',
        }, errors)
        self.assertEqual([error.split(";", 1)[0] for error in errors], [
            f"{path}:{line}: {name} redefines a DAG mode"
            for path, declarations in (
                ("crates/fret-compiler/src/emit/dag.rs", ((1, "ARITH_ADD"), (2, "ARITH_AND"), (3, "COLOR_MIX"))),
                ("crates/fret-data/src/runtime/bundle/dag/operators.rs", (
                    (2, "COLOR_WITH_ALPHA"), (3, "GRADIENT_CONIC"), (4, "SIZE_FIT_CONTENT"),
                )),
                ("crates/fret-data/src/runtime/vm/scalar.rs", (
                    (2, "ADD"), (3, "NEG"), (4, "LENGTH_TO_TRACK"), (5, "INVERSE_LERP"),
                    (6, "REMAP"), (7, "ARITH_SIZE_BASE"), (8, "SIZE_FR"),
                    (9, "ARITH_SIZE_END"), (10, "COLOR_SRGBA"),
                )),
            )
            for line, name in declarations
        ])


class SatelliteBoundaryTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.enterContext(patch.object(check_boundaries, "ROOT", self.root))

    def write(self, relative, source):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")
        return path

    def test_report_reuses_rust_sources_without_pruning_package_inputs(self):
        source = self.write("crates/sample/src/lib.rs", "mod sample;")
        generated = self.write("crates/sample/src/target/generated.rs", "generated")
        files = check_boundaries.SourceFiles()
        with (
            patch.object(Path, "read_text", autospec=True, side_effect=Path.read_text) as read,
            patch.object(Path, "rglob", autospec=True, side_effect=Path.rglob) as glob,
            patch.object(check_boundaries, "walk_source_roots", wraps=check_boundaries.walk_source_roots) as walk,
        ):
            self.assertEqual(files.rust_sources(source.parent), {source: "mod sample;", generated: "generated"})
            self.assertEqual(files.rust_sources(source.parent)[source], "mod sample;")
            self.assertEqual(list(files.walk(("crates",))), [source])
            self.assertEqual(list(files.walk(("crates",))), [source])
            self.assertEqual(files.read(source, errors="ignore"), "mod sample;")
            self.assertEqual(read.call_count, 2)
            glob.assert_called_once_with(source.parent, "*.rs")
            walk.assert_called_once_with(("crates",))
        source.write_text("mod changed;", encoding="utf-8")
        self.assertEqual(check_boundaries.SourceFiles().rust_sources(source.parent)[source], "mod changed;")

    def test_legacy_source_discovery_covers_satellites_and_skips_generated_files(self):
        paths = (
            "registries/package/main.fret", "examples/demo/main.rs", "site/demos/demo.mjs",
            "benches/package/Cargo.toml", "editors/grammar/queries/highlights.scm",
            "fuzz/fuzz_targets/parse.rs", "platform/fret-platform-windows/src/lib.rs",
            ".agents/skills/demo/SKILL.md",
        )
        expected = {self.write(path, "sample\n") for path in paths}
        for ignored in (
            "benches/target/generated.rs", "site/node_modules/package/index.js",
            "site/dist/bundled.js", "tools/check_boundaries.py", "tools/test_check_boundaries.py",
        ):
            self.write(ignored, "sample\n")

        sources = check_boundaries.collect_legacy_sources()
        self.assertEqual(set(sources), expected)

    def test_taffy_encapsulation_checks_satellite_targets_and_manifests(self):
        self.write(
            "Cargo.toml",
            '[workspace.dependencies]\ntaffy = { version = "0.16", default-features = false }\n',
        )
        self.write("crates/fret-core/Cargo.toml", "[dependencies]\ntaffy.workspace = true\n")
        self.write("crates/fret-core/tests/layout.rs", "use taffy::Layout;\n")
        self.write("examples/target/generated.rs", "use taffy::Layout;\n")
        self.write("examples/demo/tests/example.rs", "#![cfg(test)]\nuse taffy::Layout;\n")

        targets = (
            "benches/demo/benches/grid.rs", "examples/nested/demo/src/main.rs",
            "fuzz/fuzz_targets/layout.rs", "site/wasm-demos/build.rs", "platform/fret-platform-windows/src/lib.rs",
        )
        for path in targets:
            self.write(path, "// Production target.\nuse {taffy as solver};\n")
        manifests = (
            "benches/demo/Cargo.toml", "examples/nested/demo/Cargo.toml",
            "fuzz/Cargo.toml", "site/wasm-demos/Cargo.toml", "platform/fret-platform-windows/Cargo.toml",
        )
        for path in manifests:
            self.write(path, '[target."cfg(unix)".build-dependencies]\nsolver = { package = "taffy", version = "0.16" }\n')

        errors = []
        check_boundaries.check_taffy_workspace(errors)
        self.assertEqual(len(errors), len(targets) + len(manifests), errors)
        for path in targets:
            self.assertIn(f"{path}:2: taffy must remain encapsulated inside crates/fret-core", errors)
        for path in manifests:
            self.assertIn(
                f"{path} (target.cfg(unix).build-dependencies.solver): direct taffy dependency is allowed only inside crates/fret-core",
                errors,
            )


class PublicApiBoundaryTests(unittest.TestCase):
    def test_dependency_types_in_public_declarations_and_reexports(self):
        path = check_boundaries.ROOT / "crates/example/src/lib.rs"
        source = """\
use {slotmap::{SecondaryMap as Backing, Key}, notify as watcher};
pub type Rev = ::slotmap::KeyData;
pub use {std::fmt, notify::{Error as Failure, Event}};
pub use Backing as Renamed;
pub struct Config { pub sampler: Box<dyn Fn() -> Result<(), watcher::Error>> }
pub struct Tuple(pub Backing, notify::Error);
pub enum Diagnostic { Failure { error: notify::Error }, Key(slotmap::KeyData) }
pub trait Notifications { fn next(&self) -> watcher::Event; }
pub fn receive<T>(input: T) where T: Key {}
pub fn options(key: Option<slotmap /* internal */ ::KeyData>) {}
"""
        errors = []
        check_boundaries.check_public_dependency_types({path: source}, errors)
        self.assertEqual(errors, [
            f"crates/example/src/lib.rs:{line}: keep {dep} out of public API declarations"
            for line, dep in [
                (2, "slotmap"), (3, "notify"), (4, "slotmap"), (5, "notify"),
                (6, "slotmap"), (7, "notify"), (7, "slotmap"), (8, "notify"),
                (9, "slotmap"), (10, "slotmap"),
            ]
        ])

    def test_private_storage_and_implementation_details_are_allowed(self):
        path = check_boundaries.ROOT / "crates/example/src/lib.rs"
        source = """\
use slotmap::SecondaryMap;
// pub use notify::Error;
pub struct Map(SecondaryMap<Id, u8>);
pub struct WatchError(notify::Error);
pub struct Cache { private: slotmap::SlotMap<Id, u8>, pub size: usize }
pub(crate) fn watch() -> notify::Result<()> { todo!() }
pub fn public() -> usize { let _ = notify::Error::generic("pub use slotmap::*;"); 1 }
pub trait Provider { fn name() -> String { format!("{:?}", notify::Error::generic("x")) } }
impl From<notify::Error> for WatchError { fn from(error: notify::Error) -> Self { Self(error) } }
"""
        errors = []
        check_boundaries.check_public_dependency_types({path: source}, errors)
        self.assertEqual(errors, [])

    def test_scoped_imports_indirect_aliases_and_globs(self):
        path = check_boundaries.ROOT / "crates/example/src/lib.rs"
        source = """\
mod a {
    use notify::Error;
    fn internal(_: Error) {}
}
mod b {
    pub struct Error;
    pub fn ok() -> Error { Error }
}
mod c {
    use notify::*;
    pub fn leak() -> Event { todo!() }
    pub fn count() -> usize { 0 }
}
mod d {
    use notify as watcher;
    use watcher::Event;
    pub fn chained() -> Event { todo!() }
}
"""
        errors = []
        check_boundaries.check_public_dependency_types({path: source}, errors)
        self.assertEqual(errors, [
            "crates/example/src/lib.rs:11: keep notify out of public API declarations",
            "crates/example/src/lib.rs:17: keep notify out of public API declarations",
        ])

    def test_each_seam_requires_its_own_unconditional_attribute(self):
        path = "crates/example/src/lib.rs"
        source = """\
records! {
    #[non_exhaustive]
    #[derive(Clone)]
    pub struct Good { pub value: u32 }
}
// #[non_exhaustive]
#[cfg_attr(feature = "x", non_exhaustive)]
pub struct Conditional;
#[non_exhaustive]
pub enum DifferentKind { A }
pub struct Plain<'a>(&'a str);
"""
        errors = []
        with patch.object(check_boundaries, "HARDENED_SEAM_STRUCTS", {
            path: ("Good", "Conditional", "Plain", "DifferentKind"),
        }):
            check_boundaries.check_hardened_seams({check_boundaries.ROOT / path: source}, errors)
        self.assertEqual(errors, [
            f"{path}:8: Conditional must carry #[non_exhaustive]",
            f"{path}:11: Plain must carry #[non_exhaustive]",
            f"{path}: missing hardened public struct DifferentKind",
        ])


class FacadeAndStructTests(unittest.TestCase):
    def test_facade_is_a_leaf_even_for_renamed_dev_edges(self):
        errors = []
        check_boundaries.check_facade({
            "name": "fret-core",
            "dependencies": [{"name": "fret", "rename": "api", "kind": "dev"}],
        }, errors)
        self.assertEqual(len(errors), 1)
        self.assertIn("cannot depend on the fret facade", errors[0])

    def test_default_and_indirect_feature_changes_are_rejected(self):
        for key, extra in [("default", "host"), ("core", "dep:fret-host"), ("render", "wgpu")]:
            with self.subTest(key=key):
                pkg = facade_package()
                errors = []
                check_boundaries.check_facade(pkg, errors)
                self.assertEqual(errors, [])
                pkg["features"][key].append(extra)
                check_boundaries.check_facade(pkg, errors)
                self.assertIn("hostless defaults", errors[0])
        pkg = facade_package()
        next(dep for dep in pkg["dependencies"] if dep["name"] == "fret-host")["optional"] = False
        errors = []
        check_boundaries.check_facade(pkg, errors)
        self.assertIn("only optional", errors[0])

    def test_public_fields_require_literal_protection(self):
        source = '''
// pub struct Comment { pub x: u32 }
const EXAMPLE: &str = r#"pub struct Fake(pub u8);"#;
pub(crate) struct Internal { pub x: usize }
pub struct Private { pub x: bool, token: u64 }
pub struct Restricted(pub(crate) usize);
#[non_exhaustive] #[derive(Default)] pub struct Safe { pub x: u32 }
#[cfg_attr(test, non_exhaustive)] pub struct Config<T> where T: Fn(u32) { pub r#type: T }
pub struct Options<'a>(pub &'a (u32, u8), pub Vec<Result<u8, u8>>);
records! { pub struct Snapshot { #[doc = "x"] pub data: [u8; 4] } }
pub struct Rect { pub x: f32, pub y: f32, pub width: f32, pub height: f32 }
'''
        for workspace in ("crates", "kits"):
            path = check_boundaries.ROOT / workspace / "fret-new/src/config.rs"
            errors = []
            check_boundaries.check_public_structs({path: source}, errors)
            self.assertEqual([e.split(": ")[1].split()[0] for e in errors],
                             ["Config", "Options", "Snapshot", "Rect"])

    def test_extensible_configuration_needs_default(self):
        path = check_boundaries.ROOT / "crates/fret-new/src/lib.rs"
        errors = []
        check_boundaries.check_public_structs({path: """
#[non_exhaustive] pub struct NewConfig { pub scale: f32 }
#[derive(Default)] #[non_exhaustive] pub struct PaintOptions(pub u32);
#[non_exhaustive] pub struct ExtraDecoration { pub width: f32 }
impl Default for ExtraDecoration { fn default() -> Self { Self { width: 1.0 } } }
"""}, errors)
        self.assertEqual(errors, ["crates/fret-new/src/lib.rs:2: NewConfig needs Default for downstream configuration"])

    def test_only_unconditional_private_fields_prevent_downstream_literals(self):
        path = check_boundaries.ROOT / "crates/fret-new/src/lib.rs"
        errors = []
        check_boundaries.check_public_structs({path: '''
pub struct Optional { pub visible: bool, #[cfg(feature = "backend")] hidden: () }
pub struct Restricted(#[cfg(unix)] pub(crate) u8, pub u32);
pub struct Always { pub visible: bool, #[cfg(not(test))] hidden: () }
pub struct Mixed { #[cfg(feature = "source")] hidden: (), pub visible: bool, private: () }
'''}, errors)
        self.assertEqual([e.split(": ")[1].split()[0] for e in errors], ["Optional", "Restricted"])

    def test_record_macro_transcribers_require_literal_protection(self):
        for file, name in (("text/mod.rs", "ResolvedTextStyle"),
                           ("layout/query.rs", "ContainerQueryLayout")):
            with self.subTest(name=name):
                path = check_boundaries.ROOT / "crates/fret-core/src" / file
                source = path.read_text(encoding="utf-8")
                mutated = re.sub(r"#\[non_exhaustive\]\s+(?=pub struct " + name + r"\b)", "", source)
                errors = []
                check_boundaries.check_public_structs({path: mutated}, errors)
                self.assertEqual(len(errors), 1)
                self.assertIn(f"{name} needs a private field", errors[0])

    def test_record_macros_distinguish_matchers_from_repeated_output(self):
        path = check_boundaries.ROOT / "crates/fret-new/src/lib.rs"
        source = '''
macro_rules! descriptor_records {
    ($(pub struct $name:ident { $($field:ident: $ty:ty,)* })*) => {
        $(pub struct $name { $($field: $ty,)* })*
    };
    (pub struct Input { pub field: u8 }) => { pub struct Opaque { internal: bool } };
}
'''
        errors = []
        check_boundaries.check_public_structs({path: source}, errors)
        self.assertEqual(errors, [])
        mutated = source.replace("$($field: $ty,)", "$(pub $field: $ty,)")
        check_boundaries.check_public_structs({path: mutated}, errors)
        self.assertEqual(len(errors), 1)
        self.assertIn("descriptor_records!($name) needs a private field", errors[0])

    def test_removing_configuration_defaults_is_rejected(self):
        for file, name, before, after in (
            ("environment.rs", "Breakpoints", "impl Default for Breakpoints", "impl Other for Breakpoints"),
            ("patch/mod.rs", "PatchImpactReport", "[Default, Clone, PartialEq, Eq, Serialize] pub struct PatchImpactReport",
             "[Clone, PartialEq, Eq, Serialize] pub struct PatchImpactReport"),
        ):
            with self.subTest(name=name):
                path = check_boundaries.ROOT / "crates/fret-data/src" / file
                source = path.read_text(encoding="utf-8").replace(before, after)
                errors = []
                check_boundaries.check_public_structs({path: source}, errors)
                self.assertEqual(len(errors), 1)
                self.assertIn(f"{name} needs Default", errors[0])

    def test_value_exemption_is_path_and_shape_specific(self):
        path = check_boundaries.ROOT / "crates/fret-render/src/types.rs"
        rect = "pub struct Rect { pub x: f32, pub y: f32, pub width: f32, pub height: f32 }"
        errors = []
        check_boundaries.check_public_structs({path: rect}, errors)
        self.assertEqual(errors, [])
        check_boundaries.check_public_structs({path: rect[:-1] + ", pub extra: bool }"}, errors)
        self.assertEqual(len(errors), 1)
        self.assertIn("Rect needs", errors[0])


    def test_production_public_record_counterexamples(self):
        path = check_boundaries.ROOT / "crates/fret-render/src/types.rs"
        rect = "pub struct Rect { pub x: f32, pub y: f32, pub width: f32, pub height: f32 }"
        for source, expected in (
            ("pub struct Foo { pub bar: u32, #[cfg(test)] hidden: () }", ["Foo"]),
            ("#[non_exhaustive] pub struct FooConfig(pub bool); "
             "#[cfg(all(test, unix))] impl Default for FooConfig {}", ["FooConfig"]),
            ("#[cfg(test)] mod helpers { pub struct Test(pub u8); }", []),
            ("#[non_exhaustive] pub struct FooSnapshot(pub u8); "
             "#[non_exhaustive] pub struct FooDescriptor(pub u8);", ["FooSnapshot", "FooDescriptor"]),
            ("#[non_exhaustive] pub struct Stroke { pub w: f32 } "
             "#[non_exhaustive] pub struct ChatTiming { pub hold: f32 } "
             "#[non_exhaustive] pub struct UiParticlesParams { pub time: f32 } "
             "#[non_exhaustive] pub struct GridSection { pub n: u8 } "
             "#[non_exhaustive] pub struct TimelineStyle { pub w: f32 }",
             ["Stroke", "ChatTiming", "UiParticlesParams", "GridSection", "TimelineStyle"]),
            ("#[non_exhaustive] pub struct SourceEditBatch { pub files: Vec<FileEdits> }",
             ["SourceEditBatch"]),
            ("record! { pub struct Generated { item: Vec<u8> } pub struct Private { x: u8; y: u8 } }",
             ["Generated"]),
            ("fields_with_defaults! { Position { x: f32 = 0.0, } }", ["Position"]),
            ("data_records! { #[non_exhaustive] [Default] pub struct FooConfig { pub x: u8 } }", []),
            ("mod a { mod b { " + rect + " } }", ["a::b::Rect"]),
            (rect.replace("x: f32", "x: u32"), ["Rect"]),
            ("#[non_exhaustive] pub struct FooConfig(pub bool); mod other { impl Default for FooConfig {} }",
             ["FooConfig"]),
            ("#[cfg(not(test))] pub struct Production(pub u8);", ["Production"]),
        ):
            with self.subTest(source=source):
                errors = []
                check_boundaries.check_public_structs({path: source}, errors)
                self.assertEqual([e.split(": ")[1].split()[0] for e in errors], expected)

    def test_external_test_module_is_excluded(self):
        root = check_boundaries.ROOT / "crates/fret-new/src"
        errors = []
        check_boundaries.check_public_structs({
            root / "lib.rs": "#[cfg(test)] mod fixtures;",
            root / "fixtures.rs": "pub struct Helper(pub u32);",
        }, errors)
        self.assertEqual(errors, [])

    def test_fret_test_and_viewport_configurations_require_defaults(self):
        for path, name in (
            ("kits/fret-test/src/lib.rs", "Budget"),
            ("kits/fret-test/src/golden.rs", "GoldenTolerance"),
            ("kits/fret-test/src/matrix/mod.rs", "MatrixConfig"),
            ("kits/fret-test/src/matrix/mod.rs", "StepOracles"),
            ("crates/fret-canvas/src/panner/gesture.rs", "ViewportGesturePolicy"),
        ):
            with self.subTest(name=name):
                source = f"#[non_exhaustive] pub struct {name} {{ pub enabled: bool }}"
                errors = []
                check_boundaries.check_public_structs({check_boundaries.ROOT / path: source}, errors)
                self.assertEqual(errors, [f"{path}:1: {name} needs Default for downstream configuration"])

    def test_data_schema_has_no_remaining_literal_seams(self):
        self.assertFalse(any(path.startswith("crates/fret-data/src/schema")
                             for path in check_boundaries.EXISTING_LITERAL_SEAMS))

    def test_control_metadata_requires_a_default(self):
        path = check_boundaries.ROOT / "crates/fret-data/src/schema.rs"
        source = "#[non_exhaustive] pub struct ControlMetadata { pub keyed_parts: bool }"
        errors = []
        check_boundaries.check_public_structs({path: source}, errors)
        self.assertEqual(errors, [
            "crates/fret-data/src/schema.rs:1: ControlMetadata needs Default for downstream configuration"
        ])

    def test_core_has_no_remaining_literal_seams(self):
        self.assertFalse(any(path.startswith("crates/fret-core/")
                             for path in check_boundaries.EXISTING_LITERAL_SEAMS))

    def test_default_rules_match_individual_type_names_exactly(self):
        path = check_boundaries.ROOT / "kits/fret-rich-editor/src/authoring.rs"
        source = "\n".join(f"#[non_exhaustive] pub struct {name} {{ pub index: usize }}"
                           for name in ("BlockDropTarget", "CustomAnimation", "MenuPlacement"))
        errors = []
        check_boundaries.check_public_structs({path: source}, errors)
        self.assertEqual(errors, [])

    def test_core_configurations_require_defaults(self):
        path = check_boundaries.ROOT / "crates/fret-core/src/lib.rs"
        for name in (
            "FocusRecovery", "FocusScope", "NavNeighbors", "PresentationUpdate",
            "Animation", "Placement", "ContainerQueryScope", "TextureResource",
            "AspectRatioSizing", "ControlSemantics", "TextShadow", "TextStroke",
            "ThemedBackground", "DropTarget", "GestureSlop", "SpringSpec", "ResolvedTextStyle",
        ):
            with self.subTest(name=name):
                errors = []
                source = f"#[non_exhaustive] pub struct {name} {{ pub enabled: bool }}"
                check_boundaries.check_public_structs({path: source}, errors)
                self.assertEqual(errors, [
                    f"crates/fret-core/src/lib.rs:1: {name} needs Default for downstream configuration"
                ])

    def test_kits_have_no_remaining_literal_seams(self):
        self.assertFalse(any(path.startswith("kits/")
                             for path in check_boundaries.EXISTING_LITERAL_SEAMS))

    def test_literal_seams_remain_empty_across_all_publishable_crates(self):
        self.assertEqual(check_boundaries.EXISTING_LITERAL_SEAMS, {})

    def test_data_configuration_defaults(self):
        for name in ("GpuAdmissionBudget", "LocalizationProfile", "UiBlueprint", "PatchImpactReport",
                     "Breakpoints", "SurfaceRuntime", "SandboxRenderQuota"):
            with self.subTest(name=name):
                self.assertIn(name, check_boundaries.DEFAULT_SEAMS)
                path = check_boundaries.ROOT / "crates/fret-data/src/lib.rs"
                source = f"#[non_exhaustive] pub struct {name} {{ pub enabled: bool }}"
                errors = []
                check_boundaries.check_public_structs({path: source}, errors)
                self.assertEqual(errors, [
                    f"crates/fret-data/src/lib.rs:1: {name} needs Default for downstream configuration"
                ])

    def test_public_struct_allowlists_cannot_grow(self):
        for table in (check_boundaries.FIXED_RECORDS, check_boundaries.EXISTING_LITERAL_SEAMS):
            with patch.dict(table, {"extra.rs": {"Extra": "u8"}}):
                errors = []
                check_boundaries.check_public_structs({}, errors)
                self.assertIn("allowlist grew", errors[0])

    def test_roadmap_tracks_remaining_public_struct_exceptions(self):
        remaining = sum(map(len, check_boundaries.EXISTING_LITERAL_SEAMS.values()))
        roadmap = (check_boundaries.ROOT / "docs/roadmap.md").read_text(encoding="utf-8")
        self.assertRegex(roadmap, rf"`EXISTING_LITERAL_SEAMS`[^.]*\b{remaining}\b")

    def test_api_stability_requires_the_facade_features_used_by_its_examples(self):
        facade = check_boundaries.ROOT / "crates/fret"
        manifest = tomllib.loads((facade / "Cargo.toml").read_text(encoding="utf-8"))
        target = next(test for test in manifest["test"] if test["name"] == "api_stability")
        examples = (facade / "src/semver_doctests.rs").read_text(encoding="utf-8")
        modules = set(re.findall(r"\bfret::(\w+)::", examples))
        self.assertEqual(set(target["required-features"]), modules & manifest["features"].keys())

    def test_stale_public_struct_allowlist_entries_are_rejected(self):
        path = check_boundaries.ROOT / "crates/fret-new/src/lib.rs"
        with patch.dict(check_boundaries.EXISTING_LITERAL_SEAMS, {"crates/fret-new/src/lib.rs": {"Ghost": "x : u8"}}, clear=True), \
             patch.dict(check_boundaries.FIXED_RECORDS, {}, clear=True):
            errors = []
            check_boundaries.check_public_structs(
                {path: "#[non_exhaustive]\npub struct Ghost { pub x: u8 }"},
                errors,
                check_stale=True,
            )
            self.assertEqual(
                errors,
                [
                    "public struct evolution debt allowlist grew from 0 to 1",
                    "crates/fret-new/src/lib.rs: stale public struct evolution debt allowlist entry Ghost",
                ],
            )

    def test_fret_node_header_skips_state_scope_and_bare_directives(self):
        source = (
            '@fret(1)\n'
            'export component DataTable() {\n'
            '    button(key: "k") @item_group state_scope sort_head as export part column: Skin<Paint> {\n'
            '        on click => emit self::sort()\n'
            '    }\n'
            '}\n'
        )
        path = check_boundaries.ROOT / "registries/fret-ui-app/src/components/data_table.fret"
        errors = []
        check_boundaries.check_official_registry_sources({path: source}, errors, require_all_allowances=False)
        self.assertEqual(errors, [])


def facade_package():
    manifest = tomllib.loads((check_boundaries.ROOT / "crates/fret/Cargo.toml").read_text())
    return {
        "name": "fret",
        "features": manifest["features"],
        "dependencies": [{"name": name, "optional": spec["optional"]}
                         for name, spec in manifest["dependencies"].items()],
    }


class DependencyRequirementTests(unittest.TestCase):
    def test_editor_segmentation_requires_identical_locks_and_approved_floor(self):
        for floor, aligned, valid in (("1.14", True, True), ("1.14", False, False), ("2", True, False)):
            with patch.object(check_boundaries, "segmentation_locks_match", return_value=aligned):
                errors = []
                check_boundaries.check_dependency_versions([
                    {"unicode-segmentation": {"1": "Cargo.toml [workspace.dependencies]"}},
                    {"unicode-segmentation": {floor: "kits/Cargo.toml [workspace.dependencies]"}},
                ], errors)
                self.assertEqual(not errors, valid)

    def test_identical_segmentation_declarations_still_check_floor_and_locks(self):
        for floor, aligned in [("1.14", False), ("1", True), ("1", False)]:
            with patch.object(check_boundaries, "segmentation_locks_match", return_value=aligned) as locks:
                errors = []
                check_boundaries.check_dependency_versions([
                    {"unicode-segmentation": {floor: prefix + "Cargo.toml [workspace.dependencies]"}}
                    for prefix in ("", "kits/")
                ], errors)
                locks.assert_called_once()
                self.assertTrue(errors)

    def test_editor_segmentation_checks_resolved_versions_in_all_three_locks(self):
        with TemporaryDirectory() as directory, patch.object(check_boundaries, "ROOT", Path(directory)):
            for versions, valid in [(("1.14.0",) * 3, True), (("1.13.1",) * 3, False),
                                    (("1.14.0", "1.14.0", "1.15.0"), False)]:
                for name, version in zip(("Cargo.lock", "kits/Cargo.lock", "fuzz/Cargo.lock"), versions):
                    lock = Path(directory) / name
                    lock.parent.mkdir(exist_ok=True)
                    lock.write_text(f'[[package]]\nname = "unicode-segmentation"\nversion = "{version}"\n')
                self.assertEqual(check_boundaries.segmentation_locks_match(), valid)

    def test_versionless_git_dependencies_must_inherit_by_package_name(self):
        source = {"git": "https://example.com/serde.git", "rev": "abc123"}
        for alias, spec in [("serde", source), ("my_serde", {**source, "package": "serde"})]:
            with self.subTest(alias=alias):
                errors = []
                requirements = check_boundaries.dependency_requirements(
                    "Cargo.toml", {"dependencies": {"serde": "1"}},
                    {Path("member/Cargo.toml"): {"dependencies": {alias: spec}}}, errors,
                )
                self.assertEqual(errors, [
                    "member/Cargo.toml [dependencies]: serde must inherit from Cargo.toml with workspace = true",
                ])
                self.assertEqual(requirements, {"serde": {"1": "Cargo.toml [workspace.dependencies]"}})

    def test_inherited_and_path_dependencies_do_not_redeclare_external_versions(self):
        errors = []
        requirements = check_boundaries.dependency_requirements(
            "Cargo.toml", {"dependencies": {"serde": {"git": "https://example.com/serde.git"}}},
            {Path("member/Cargo.toml"): {"dependencies": {
                "serde": {"workspace": True},
                "local": {"package": "serde", "path": "../local", "version": "2"},
            }}}, errors,
        )
        self.assertEqual(errors, [])
        self.assertEqual(requirements, {})

    def test_two_members_disagree_on_an_unshared_dependency(self):
        errors = []
        requirements = check_boundaries.dependency_requirements("Cargo.toml", {}, {
            Path("first/Cargo.toml"): {"dependencies": {"codec": "1"}},
            Path("second/Cargo.toml"): {"dev-dependencies": {
                "other": {"package": "codec", "version": "2"},
            }},
        }, errors)
        check_boundaries.check_dependency_versions([requirements], errors)
        self.assertEqual(errors, [
            "codec: inconsistent intra-workspace version requirements: "
            "first/Cargo.toml [dependencies] = '1', second/Cargo.toml [dev-dependencies] = '2'",
        ])


class BoundaryReportTests(unittest.TestCase):
    workspaces = {
        "Cargo.toml": check_boundaries.ALLOWED_INTERNAL_DEPS,
        "kits/Cargo.toml": check_boundaries.KIT_DEPS,
        "fuzz/Cargo.toml": {"fret-fuzz": set()},
    }

    @classmethod
    def setUpClass(cls):
        cls.shader_paths = check_boundaries.collect_shader_paths()
        # Capture the real reader before report() patches it. Failed reads propagate
        # to the facade checker for the requested path, never to class setup.
        cls.read_facade = staticmethod(cache(check_boundaries.read_manifest))

    def report(
        self, dependencies=None, resolved=None, manifests=None, package_paths=None, trees=None,
        *, offline="false", cargo_errors=None, rust_sources=None, library_sources=None, legacy_sources=None,
        proc_macros=(),
    ):
        dependencies = dependencies or {}
        resolved = resolved or {}
        manifests = manifests or {}
        package_paths = package_paths or {}
        trees = trees or {}
        cargo_errors = cargo_errors or {}
        commands = []

        def package(name, manifest):
            if name == "fret":
                return dict(facade_package(), id=name, targets=[],
                            manifest_path=str(check_boundaries.ROOT / "crates/fret/Cargo.toml"))
            paths = {
                "Cargo.toml": f"crates/{name}/Cargo.toml",
                "kits/Cargo.toml": f"kits/{name}/Cargo.toml",
                "fuzz/Cargo.toml": manifest,
                "examples/settings-starter/Cargo.toml": manifest,
                "editors/tree-sitter-fret/Cargo.toml": manifest,
            }
            if name in check_boundaries.PLATFORM_ADAPTER_CRATES and manifest == "Cargo.toml":
                paths[manifest] = f"platform/{name}/Cargo.toml"
            return {
                "id": name,
                "name": name,
                "manifest_path": str(check_boundaries.ROOT / package_paths.get((manifest, name), paths[manifest])),
                "targets": [{"kind": ["proc-macro"]}] if name in proc_macros else [],
                "dependencies": dependencies.get((manifest, name), dependencies.get(name, [])),
            }

        def check_output(command, **_kwargs):
            commands.append(command)
            if command == ["rustc", "--print", "target-list"]:
                return "riscv64gc-unknown-linux-gnu\nx86_64-pc-windows-msvc\nx86_64-unknown-linux-gnu\n"
            manifest = command[command.index("--manifest-path") + 1]
            if diagnostic := cargo_errors.get((command[1], manifest, "--offline" in command)):
                raise subprocess.CalledProcessError(101, command, stderr=diagnostic)
            if command[1] == "tree":
                self.assertIn("--locked", command)
                self.assertEqual(command[command.index("--color") + 1], "never")
                edges = command[command.index("--edges") + 1]
                self.assertIn(edges, {"normal", "normal,build", "normal,build,dev"})
                root = command[command.index("--package") + 1]
                target = command[command.index("--target") + 1]
                return trees.get((root, target, edges), trees.get((root, target), f"0 {root} v1.0.0\n"))

            if manifest in {"crates/fret-host/Cargo.toml", "crates/fret-driver/Cargo.toml", "crates/fret/Cargo.toml"}:
                manifest = "Cargo.toml"
            elif Path(manifest).is_absolute() and "backend-cpu" in command:
                manifest = "examples/settings-starter/Cargo.toml"
            members = self.workspaces.get(
                manifest,
                {"tree-sitter-fret": set()} if manifest == "editors/tree-sitter-fret/Cargo.toml" else {"fret-settings-starter": set()},
            )
            packages = [package(name, manifest) for name in members]
            result = {"packages": packages, "workspace_members": list(members)}
            if "--no-deps" not in command:
                if "--no-default-features" in command:
                    feature = command[command.index("--features") + 1]
                    edges = resolved.get((manifest, feature), {})
                else:
                    edges = resolved.get(manifest, {})
                names = set(edges) | {dep["pkg"] for deps in edges.values() for dep in deps}
                packages.extend(package(name, manifest) for name in sorted(names - members.keys()))
                result["resolve"] = {"nodes": [
                    {"id": pkg["id"], "deps": edges.get(pkg["id"], [])} for pkg in packages
                ]}
            return json.dumps(result)

        def run(command, **_kwargs):
            try:
                return subprocess.CompletedProcess(command, 0, check_output(command), "")
            except subprocess.CalledProcessError as error:
                return subprocess.CompletedProcess(command, error.returncode, "", error.stderr)

        default_root_workspace = {
            "lints": {"rust": {"unsafe_code": "forbid", "unsafe_op_in_unsafe_fn": "deny"}},
            "dependencies": {
                "taffy": {
                    "version": "0.16",
                    "default-features": False,
                    "features": ["std", "flexbox", "grid", "calc"],
                }
            }
        }

        def read_manifest(path):
            relative = path.relative_to(check_boundaries.ROOT).as_posix()
            if relative in manifests:
                return manifests[relative]
            if relative == "kits/Cargo.toml":
                return {"workspace": {"dependencies": {"pulldown-cmark": {"version": "0.13", "default-features": False}}}}
            if relative == "kits/fret-rich-doc/Cargo.toml":
                return {"lints": {"rust": {"unsafe_code": "forbid"}},
                        "dependencies": {"pulldown-cmark": {"workspace": True, "optional": True}}}
            if path.name == "fret.toml" or relative == "editors/tree-sitter-fret/Cargo.toml":
                return self.read_facade(path)
            if relative == "Cargo.toml":
                return {
                    "workspace": default_root_workspace,
                    "lints": {"rust": {"unsafe_code": "forbid"}},
                }
            if relative in {f"platform/{name}/Cargo.toml" for name in check_boundaries.AUDITED_FFI_ADAPTERS}:
                return {"lints": {"rust": {"unsafe_op_in_unsafe_fn": "deny"}}}
            return {
                "workspace": {},
                "lints": {"rust": {"unsafe_code": "forbid"}},
            }

        stdout, stderr = StringIO(), StringIO()
        seam_sources = {
            check_boundaries.ROOT / path: "\n".join(f"#[non_exhaustive]\npub struct {name};" for name in names)
            for path, names in check_boundaries.HARDENED_SEAM_STRUCTS.items()
        }
        orig_check_public_structs = check_boundaries.check_public_structs
        with (
            patch.dict(os.environ, {"CARGO_NET_OFFLINE": offline}),
            patch.object(check_boundaries.subprocess, "check_output", side_effect=check_output),
            patch.object(check_boundaries.subprocess, "run", side_effect=run),
            patch.object(check_boundaries, "read_manifest", side_effect=read_manifest),
            patch.object(check_boundaries.SourceFiles, "rust_sources", side_effect=rust_sources, return_value={}),
            patch.object(check_boundaries, "check_rust_sources",
                         side_effect=check_boundaries.check_rust_sources if rust_sources else None),
            patch.object(check_boundaries, "check_official_library_externs", side_effect=(
                partial(check_boundaries.check_official_library_externs, sources=library_sources)
                if library_sources is not None else None
            )),
            patch.object(check_boundaries, "collect_shader_paths", return_value=self.shader_paths),
            patch.object(check_boundaries, "walk_source_roots", return_value=()),
            patch.object(check_boundaries, "collect_legacy_sources",
                         return_value=seam_sources | (legacy_sources or {}) | (library_sources or {})),
            patch.object(check_boundaries, "check_public_structs",
                         side_effect=lambda sources, errors, **_kw: orig_check_public_structs(
                             sources, errors, check_stale=False
                         )),
            redirect_stdout(stdout), redirect_stderr(stderr),
        ):
            status = check_boundaries.main()
        return status, stdout.getvalue(), stderr.getvalue(), commands

    def test_source_checks_pass_on_repository_and_propagate_failures_through_main(self):
        errors = []
        files = check_boundaries.SourceFiles()
        check_boundaries.check_rust_sources(files, errors)
        check_boundaries.check_official_library_externs(errors)
        check_boundaries.check_taffy_workspace(errors, files)
        sources = check_boundaries.collect_legacy_sources(files)
        check_boundaries.check_official_registry_sources(sources, errors)
        check_boundaries.check_legacy_rust_symbols(sources, errors)
        check_boundaries.check_host_ime_sources(sources, errors)
        self.assertEqual(errors, [])

        root = check_boundaries.ROOT
        runtime = root / "crates/fret-core/src/lib.rs"
        host = root / "crates/fret-host/src/surface/native.rs"
        library = root / "registries/fret-ui-app/src/sample.fret"
        samples = {
            runtime.parent: {runtime: "fn tick() { Instant::now(); }"},
            host.parent.parent: {host: "use winit::window::Window;\nfn update() { state.lock().ok(); }"},
        }
        status, _, stderr, _ = self.report(
            rust_sources=lambda directory: samples.get(directory, {}),
            library_sources={library: 'extern readonly demo: String = "app.demo"\ncomponent Panel() { button() }'},
            legacy_sources={root / "kits/example/src/lib.rs": "fn legacy_read() {}"},
        )
        self.assertEqual(status, 1)
        self.assertIn("crates/fret-core/src/lib.rs:1: Instant::now is forbidden", stderr)
        self.assertIn("fret-host/src/surface/native.rs:1: winit: native window types", stderr)
        self.assertIn("crates/fret-host/src/surface/native.rs:2: .lock().ok() discards lock poison", stderr)
        self.assertIn("registries/fret-ui-app/src/sample.fret:1: reusable library module declares", stderr)
        self.assertIn("registries/fret-ui-app/src/sample.fret:2: Panel uses raw button", stderr)
        self.assertIn("kits/example/src/lib.rs:1: pre-release legacy Rust symbol fn legacy_read", stderr)

    def test_curated_official_library_facades_pass(self):
        errors = []
        check_boundaries.check_official_library_facades(errors)
        self.assertEqual(errors, [])

    def test_broken_facade_is_reported_when_requested(self):
        relative = check_boundaries.OFFICIAL_LIBRARY_FACADES[0][0]
        read = self.read_facade

        def broken(path):
            if path == check_boundaries.ROOT / relative:
                return tomllib.loads("[exports")
            return read(path)

        with patch.object(self, "read_facade", side_effect=broken):
            status, _, stderr, _ = self.report()
        self.assertEqual(status, 1)
        self.assertIn(f"{relative}: could not read library manifest:", stderr)
        self.assertEqual(stderr.count("could not read library manifest"), 1)

    def test_official_library_facades_reject_deep_exports_in_registries_and_mirrors(self):
        leaks = (
            ("registries/fret-ui-app/fret.toml", "./components/foo.fret", "src/components/foo.fret"),
            ("kits/fret-ui-assets/assets/fret-ui-studio/fret.toml", "./stories/foo.fret", "src/stories/foo.fret"),
            ("registries/fret-ui-game/fret.toml", "./themes/desktop.fret", "src/themes/desktop.fret"),
            ("kits/fret-ui-assets/assets/fret-ui-icons/fret.toml", "./index.fret", "src/index.fret"),
            ("registries/recipes/hud/fret.toml", "./hotbar.fret", "src/hotbar.fret"),
            ("kits/fret-ui-assets/assets/fret-ui-hud/fret.toml", "./index.fret", "src/index.fret"),
        )
        manifests = {}
        for path, subpath, module in leaks:
            manifest = check_boundaries.read_manifest(check_boundaries.ROOT / path)
            manifest["exports"][subpath] = module
            manifests[path] = manifest
        status, _, stderr, _ = self.report(manifests=manifests)
        self.assertEqual(status, 1)
        for path, subpath, _ in leaks:
            self.assertIn(f"{path}: [exports] entry {subpath!r} is outside the official library facades", stderr)

    def test_only_violating_crates_report_failed(self):
        dependencies = {
            "fret-core": [{"name": "fret-base", "kind": None}],
            "fret-data": [{"name": "winit", "kind": None}],
        }
        status, stdout, stderr, _ = self.report(dependencies=dependencies)
        self.assertEqual(status, 1)
        statuses = dict(
            (line.split()[0], line.split()[-1])
            for line in stdout.splitlines()
            if line.endswith(("[OK]", "[FAILED]")) and not line.strip().startswith("WGSL manifest")
        )
        self.assertEqual(
            statuses,
            {
                name: "[FAILED]" if name in dependencies else "[OK]"
                for packages in self.workspaces.values()
                for name in packages
            },
        )
        self.assertIn("disallowed internal dependencies ['fret-base']", stderr)
        self.assertIn("forbidden external dependencies ['winit']", stderr)

    def test_editor_lsp_headless_closure(self):
        root = "fret-editor-lsp"
        errors = []
        check_boundaries.check_runtime_sources({
            check_boundaries.ROOT / "kits/fret-editor-lsp/src/view.rs": "fn render() { UiTree::new(); }",
        }, errors)
        self.assertEqual(len(errors), 1)
        for dep in ("tokio", "fret-editor", "fret-core", "fret-render", "fret-host"):
            tree = f"0 {root} v1\n1 ls-types v1\n2 {dep} v1\n"
            status, _, stderr, commands = self.report(trees={(root, "all", "normal,build"): tree})
            self.assertEqual(status, 1)
            self.assertIn(f"forbidden headless dependency: {dep}", stderr)
            self.assertEqual({"--no-default-features" in c for c in commands if root in c}, {True, False})

    def test_ai_headless_closure(self):
        root = "fret-editor-ai"
        errors = []
        check_boundaries.check_runtime_sources({
            check_boundaries.ROOT / "kits/fret-editor-ai/src/view.rs": "fn render() { UiTree::new(); }",
        }, errors)
        self.assertEqual(len(errors), 1)
        tree = f"0 {root} v1\n1 fret-editor-diff v1\n2 parley v1\n"
        status, _, stderr, commands = self.report(trees={(root, "all", "normal,build"): tree})
        self.assertEqual(status, 1)
        self.assertIn("forbidden headless dependency: parley", stderr)
        self.assertEqual({"--no-default-features" in c for c in commands if root in c}, {True, False})

    def test_diff_engine_headless_closure(self):
        root = "fret-editor-diff"
        errors = []
        check_boundaries.check_runtime_sources({
            check_boundaries.ROOT / "kits/fret-editor-diff/src/view.rs": "fn render() { UiTree::new(); }",
        }, errors)
        self.assertEqual(len(errors), 1)
        tree = f"0 {root} v1\n1 fret-editor-core v1\n2 parley v1\n"
        status, _, stderr, commands = self.report(trees={(root, "all", "normal,build"): tree})
        self.assertEqual(status, 1)
        self.assertIn("forbidden headless dependency: parley", stderr)
        self.assertEqual({"--no-default-features" in c for c in commands if root in c}, {True, False})

    def test_rich_editor_isolation(self):
        root = "fret-rich-editor"
        self.assertEqual(check_boundaries.KIT_DEPS[root], {"fret-rich-doc", "fret-editor", "fret-core", "fret-render"})
        for name in ("fret-editor", "fret-rich-doc", "fret-render", "fret-core", "fret-base", "fret-data",
                     "fret-loader", "fret-compiler", "fret-host", "fret-wgpu", "fret-cpu", "fret-editor-treesitter",
                     "fret-platform-linux", "winit"):
            with self.subTest(name=name):
                tree = f"0 {root} v1\n1 helper v1\n2 {name} v1\n"
                status, _, stderr, _ = self.report(trees={(root, "all", "normal,build"): tree})
                self.assertEqual(status, int(name not in check_boundaries.KIT_DEPS[root]), stderr)
        path = check_boundaries.ROOT / "kits/fret-rich-editor/src/lib.rs"
        for code, count in (("fn paint() {}", 0), ("fn paint() { UiTree::new(); }", 1), ("struct TsfEdit;", 1)):
            errors = []
            check_boundaries.check_runtime_sources({path: code}, errors)
            check_boundaries.check_host_ime_sources({path: code}, errors)
            self.assertEqual(len(errors), count, errors)

    def test_rich_document_headless_features(self):
        root = "fret-rich-doc"
        self.assertEqual(check_boundaries.KIT_DEPS[root], {"fret-editor-core"})
        self.assertIn(root, check_boundaries.RUNTIME_SOURCE_CRATES)
        for dependency, violations in (("fret-editor-core", 0), ("smallvec", 0), ("serde", 5),
                                       ("serde_json", 5), ("pulldown-cmark", 4), ("unicase", 4), ("fret-core", 7), ("tree-sitter", 7),
                                       ("winit-core", 7), ("vello", 7), ("wayland-client", 7),
                                       ("tokio", 7), ("tower-lsp-server", 7),
                                       ("parley", 7), ("winit", 7), ("fret-host", 7)):
            with self.subTest(dependency=dependency):
                tree = f"0 {root} v1\n1 helper v1\n2 {dependency} v1\n"
                status, _, stderr, commands = self.report(trees={(root, "all", "normal,build"): tree})
                self.assertEqual(status, int(bool(violations)), stderr)
                self.assertEqual(stderr.count(f"forbidden headless dependency: {dependency}"), violations)
                self.assertTrue(any(root in c and "--all-features" in c and "normal,build" in c for c in commands))

    def test_rich_document_feature_isolation(self):
        for feature, forbidden in (("html", "pulldown-cmark"), ("html", "unicase"),
                                   ("html", "serde"), ("markdown", "serde_json"),
                                   ("--all-features", "getopts"), ("--all-features", "pulldown-cmark-escape")):
            def tree(*args):
                return f"1 {forbidden} v1" if feature in args else ""
            with patch.object(check_boundaries.CargoQueries, "output", side_effect=tree):
                errors = []
                check_boundaries.check_dependency_closures(check_boundaries.CargoQueries(), "kits/Cargo.toml",
                                                            {"fret-rich-doc"}, errors)
                self.assertEqual(len(errors), 1, errors)
                self.assertIn(feature, errors[0])
                self.assertIn(forbidden, errors[0])

    def test_markdown_dependency_must_inherit_optional_minimal_parser(self):
        shared = {"default-features": False}
        local = {"workspace": True, "optional": True}
        for workspace, member in (({}, local), ({"default-features": True}, local),
                                  (shared, {"workspace": True}), (shared, {"optional": True}),
                                  (shared, dict(local, **{"default-features": True}))):
            errors = []
            check_boundaries.check_markdown_dependency(
                {"workspace": {"dependencies": {"pulldown-cmark": workspace}}},
                {"dependencies": {"pulldown-cmark": member}}, errors)
            self.assertTrue(errors)

    def test_markdown_dependency_rejects_explicit_parser_features(self):
        for feature in ("default", "html", "getopts"):
            for inherited in (True, False):
                with self.subTest(feature=feature, inherited=inherited):
                    shared = {"default-features": False}
                    local = {"workspace": True, "optional": True}
                    dep = shared if inherited else local
                    dep["features"] = [feature]
                    errors = []
                    check_boundaries.check_markdown_dependency(
                        {"workspace": {"dependencies": {"pulldown-cmark": shared}}},
                        {"dependencies": {"pulldown-cmark": local}}, errors)
                    self.assertEqual(len(errors), 1, errors)
                    self.assertIn(feature, errors[0])

    def test_editor_kernel_only_admits_unicode_segmentation(self):
        root = "fret-editor-core"
        for dep in ("fret-core", "wgpu", "tree-sitter", "arbitrary-new-dep"):
            with self.subTest(dep=dep):
                status, _, stderr, _ = self.report(dependencies={root: [{"name": dep}]})
                self.assertEqual(status, 1)
                self.assertIn(dep, stderr)
        tree = f"0 {root} v1\n1 unicode-segmentation v1\n2 parley v1\n"
        status, _, stderr, _ = self.report(trees={(root, "all", "normal,build"): tree})
        self.assertEqual(status, 1)
        self.assertIn("forbidden normal/build dependency in closure: parley", stderr)
        self.assertIn(root, check_boundaries.RUNTIME_SOURCE_CRATES)
        errors = []
        check_boundaries.check_runtime_sources({
            check_boundaries.ROOT / "kits/fret-editor-core/src/lib.rs":
                'fn f() { Instant::now(); SystemTime::now(); std::fs::read("x"); }',
        }, errors)
        self.assertEqual(len(errors), 3)

    def test_editor_rejects_build_only_transitive_leaks_but_allows_dev_tools(self):
        root = "fret-editor-core"
        normal = f"0 {root} v1\n1 unicode-segmentation v1\n"
        status, _, stderr, _ = self.report(trees={
            (root, "all", "normal"): normal,
            (root, "all", "normal,build"): normal + "2 wgpu v1\n",
        })
        self.assertEqual(status, 1)
        self.assertIn("forbidden normal/build dependency in closure: wgpu", stderr)
        status, _, stderr, _ = self.report(dependencies={root: [{"name": "allocation-counter", "kind": "dev"}]})
        self.assertEqual(status, 0, stderr)

    def test_tree_sitter_requires_explicit_companion(self):
        name = "fret-editor-treesitter"
        self.assertEqual(check_boundaries.KIT_DEPS[name], {"fret-editor-core"})
        self.assertIn(name, check_boundaries.RUNTIME_SOURCE_CRATES)
        status, _, stderr, _ = self.report(dependencies={name: [{"name": "fret-editor"}]})
        self.assertEqual(status, 1)
        self.assertIn("disallowed internal dependencies ['fret-editor']", stderr)
        for root in ("fret-rich-doc", "fret-editor-core", "fret-editor", "fret-host", "fret-web-player"):
            for dep in ("tree-sitter", "tree-sitter-fret", name):
                with self.subTest(root=root, dep=dep):
                    status, _, stderr, commands = self.report(trees={
                        (root, target, "normal,build,dev"): f"0 {root} v1\n1 helper v1\n2 {dep} v1\n"
                        for target in ("all", "x86_64-pc-windows-msvc")
                    })
                    self.assertEqual(status, 1)
                    self.assertIn(f"{root} -> helper -> {dep}", stderr)
                    self.assertTrue(any("--all-features" in c and root in c and "normal,build,dev" in c
                                        for c in commands))

    def test_all_editor_crates_require_forbid_unsafe(self):
        for name in ("fret-editor-core", "fret-editor", "fret-editor-treesitter"):
            with self.subTest(name=name):
                status, _, stderr, _ = self.report(manifests={f"kits/{name}/Cargo.toml": {
                    "lints": {"rust": {"unsafe_op_in_unsafe_fn": "deny"}},
                }})
                self.assertEqual(status, 1)
                self.assertIn(f'{name}: expected unsafe_code = "forbid"', stderr)

    def test_editor_does_not_join_mutually_exclusive_platform_edges(self):
        status, _, stderr, commands = self.report(trees={
            ("fret-editor", "all", "normal,build,dev"): "0 fret-editor v1\n1 unix v1\n2 tree-sitter v1\n",
            ("fret-editor", "x86_64-unknown-linux-gnu", "normal,build,dev"): "0 fret-editor v1\n1 unix v1\n",
        })
        self.assertEqual(status, 0, stderr)
        self.assertTrue(any("fret-editor" in c and "--all-features" in c and "normal,build,dev" in c
                            and "x86_64-unknown-linux-gnu" in c for c in commands))

    def test_editor_hostless_calls(self):
        path = check_boundaries.ROOT / "kits/fret-editor-core/src/lib.rs"
        for snippet in ["use std::time::Instant as Clock; Clock::now()",
                        "use std::time::SystemTime as Date; Date::now()", "stamp.elapsed()",
                        "std::path::Path::exists(p)", *[f'p.{name}()' for name in (
                            "exists", "is_file", "is_dir", "metadata", "symlink_metadata",
                            "canonicalize", "read_dir", "try_exists")]]:
            errors = []
            check_boundaries.check_runtime_sources({path: f"fn f() {{ {snippet}; }}"}, errors)
            self.assertEqual(len(errors), 1, snippet)
        errors = []
        check_boundaries.check_runtime_sources({path:
            'fn tick(now: std::time::Instant, p: &std::path::Path) { p.join("a").extension(); clock.elapsed(now); roots.canonicalize(uri); }'}, errors)
        self.assertFalse(errors)

    def test_editor_rejects_scratch_trees(self):
        path = check_boundaries.ROOT / "kits/fret-editor/src/nested.rs"
        for code in ("UiTree::new()", "fret_core::UiTree :: default()", "let tree: UiTree = Default::default();",
                     "struct Scratch { tree: UiTree }", "use fret_core::UiTree as Tree; Tree::new()",
                     "let tree: fret_core::UiTree = Default::default();", "type Tree = fret_core::UiTree;",
                     "struct Scratch(Option<fret_core::UiTree>);",
                     "struct Scratch(fret_core::UiTree); Scratch(Default::default());",
                     "struct Scratch(::fret_core::UiTree);", "::fret_core::UiTree::new()",
                     "struct Scratch(pub UiTree);", "let t = &::fret_core::UiTree::new();",
                     "let t: ::fret_core::UiTree = Default::default();",
                     "use fret_core::UiTree as Tree; let t: Tree = Default::default();",
                     "fn f(t: &mut UiTree) { std::mem::take(t); }",
                     "fn f(t: &'a mut ::fret_core::UiTree) { std::mem::take(&mut *t); }",
                     "use std::mem::{take as extract}; fn f(t: &mut UiTree, cb: fn()) { extract(t); }",
                     "use core::mem as m; fn f(t: &mut UiTree) { m::replace(t, Default::default()); }",
                     "use fret_core::UiTree as Tree; fn f(t: &mut Tree) { std::mem::replace(t, Default::default()); }"):
            errors = []
            check_boundaries.check_runtime_sources({path: code}, errors)
            self.assertTrue(errors, code)
        errors = []
        check_boundaries.check_runtime_sources({path: 'fn mount(t: &UiTree) {} // UiTree::new()'}, errors)
        self.assertFalse(errors)

    def test_editor_permits_borrowed_trees(self):
        path = check_boundaries.ROOT / "kits/fret-editor/src/nested.rs"
        for code in ("use fret_core::UiTree as Tree; fn f(t: &Tree) {}",
                     "struct Host<'a>(&'a ::fret_core::UiTree);",
                     "fn f(t: &::fret_core::UiTree) { let x: &UiTree = t; }",
                     "fn f(t: &mut UiTree) {} fn g(t: &mut usize) { std::mem::take(t); }",
                     "use std::mem::take; fn f(t: &mut UiTree) { take(&mut t.queue); }",
                     "fn f(t: &mut UiTree, n: &mut usize) { std::mem::take(n); borrow(t); }",
                     "fn f(t: &mut UiTree, n: &mut usize) { std::mem::replace(n, 3); borrow(t); }"):
            errors = []
            check_boundaries.check_runtime_sources({path: code}, errors)
            self.assertFalse(errors, code)

    def test_editor_geometry_only_uses_kernel_core_and_render(self):
        edges = [{"name": name} for name in ("fret-editor-core", "fret-core", "fret-render")]
        status, _, stderr, _ = self.report(dependencies={"fret-editor": edges})
        self.assertEqual(status, 0, stderr)
        status, _, stderr, _ = self.report(dependencies={
            "fret-editor": [*edges, {"name": "fret-base"}, {"name": "ropey"}],
            "fret-core": [{"name": "fret-editor"}],
        })
        self.assertEqual(status, 1)
        self.assertIn("fret-editor: disallowed internal dependencies ['fret-base']", stderr)
        self.assertIn("fret-editor: forbidden external dependencies ['ropey']", stderr)
        self.assertIn("fret-core: disallowed internal dependencies ['fret-editor']", stderr)

    def test_gridloom_core_is_allowed_only_with_no_runtime_features(self):
        for options, expected_status in (
            ({"uses_default_features": False, "features": []}, 0),
            ({}, 1),
            ({"uses_default_features": True}, 1),
            ({"uses_default_features": False, "features": ["std"]}, 1),
        ):
            with self.subTest(options=options):
                edge = {"name": "gridloom-core", "rename": "grid", "target": "cfg(windows)", **options}
                status, _, stderr, _ = self.report(dependencies={"fret-table": [edge]})
                self.assertEqual(status, expected_status, stderr)
                self.assertEqual(
                    "fret-table: gridloom-core must use its feature-free headless build" in stderr,
                    expected_status == 1,
                )

    def test_fret_table_rejects_the_gridloom_facade(self):
        status, _, stderr, _ = self.report(dependencies={"fret-table": [{"name": "gridloom"}]})
        self.assertEqual(status, 1)
        self.assertIn("fret-table: forbidden external dependencies ['gridloom']", stderr)

    def test_members_must_inherit_workspace_versions_even_for_target_aliases(self):
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            with self.subTest(section=section):
                status, _, stderr, _ = self.report(manifests={
                    "kits/Cargo.toml": {"workspace": {"dependencies": {
                        "pulldown-cmark": {"version": "0.13", "default-features": False},
                        "codec": "1", "layout": {"package": "dockspace", "version": "0.9.0"},
                    }}},
                    "kits/fret-dockspace/Cargo.toml": {
                        "lints": {"rust": {"unsafe_code": "forbid"}},
                        section: {"codec": "1"},
                        "target": {"cfg(unix)": {section: {
                            "alias": {"package": "dockspace", "version": "0.9.0", "optional": True},
                        }}},
                    },
                })
                self.assertEqual(status, 1)
                self.assertIn(f"[{section}]: codec must inherit", stderr)
                self.assertIn(f"[target.cfg(unix).{section}]: dockspace must inherit", stderr)

    def test_cross_workspace_versions_include_fuzz_root_package_and_renames(self):
        for version in ("0.16", "=0.16", "0.17"):
            with self.subTest(version=version):
                status, _, stderr, _ = self.report(manifests={
                    "kits/Cargo.toml": {"workspace": {"dependencies": {
                        "pulldown-cmark": {"version": "0.13", "default-features": False},
                        "layout": {"package": "taffy", "version": "0.16"}, "dockspace": "0.9.0",
                    }}},
                    "kits/fret-dockspace/Cargo.toml": {
                        "lints": {"rust": {"unsafe_code": "forbid"}},
                        "dependencies": {"dockspace": {"workspace": True, "features": ["serde"]}},
                    },
                    "fuzz/Cargo.toml": {
                        "workspace": {}, "lints": {"rust": {"unsafe_code": "forbid"}},
                        "dependencies": {"taffy": version},
                        "dev-dependencies": {"local": {"path": "../local", "version": "2"}},
                    },
                })
                if version == "0.16":
                    self.assertEqual(status, 0, stderr)
                else:
                    self.assertEqual(status, 1)
                    self.assertIn("taffy: inconsistent cross-workspace version requirements", stderr)
                    self.assertIn("kits/Cargo.toml [workspace.dependencies]", stderr)
                    self.assertIn("fuzz/Cargo.toml [dependencies]", stderr)

    def test_aliased_target_dockspace_edges_are_restricted_for_every_kind(self):
        for kind in (None, "build", "dev"):
            with self.subTest(kind=kind):
                edge = {"name": "dockspace", "rename": "layout", "kind": kind, "target": "cfg(windows)"}
                status, _, stderr, _ = self.report(dependencies={"fret-core": [edge]})
                self.assertEqual(status, 1)
                self.assertIn("crates/fret-core/Cargo.toml: dockspace", stderr)
                status, _, stderr, _ = self.report(dependencies={
                    "fret-host": [edge], "fret-dockspace": [edge],
                })
                self.assertEqual(status, 0, stderr)

    def test_driver_rejects_windowing_and_accessibility_in_all_features(self):
        status, _, stderr, _ = self.report(
            dependencies={"fret-driver": [
                {"name": "winit-core", "rename": "native", "kind": "dev", "target": "cfg(windows)"},
            ]},
            resolved={"Cargo.toml": {
                "fret-driver": [self.edge("helper", "dev")],
                "helper": [self.edge("accesskit_xplat", "build")],
            }},
        )
        self.assertEqual(status, 1)
        self.assertIn("fret-driver: forbidden external dependencies ['winit-core']", stderr)
        self.assertIn("fret-driver -> helper -> accesskit_xplat", stderr)

    def test_dockspace_owner_is_matched_by_manifest_path_even_for_inactive_declarations(self):
        for kind in (None, "build", "dev"):
            with self.subTest(kind=kind):
                status, _, stderr, _ = self.report(
                    dependencies={("fuzz/Cargo.toml", "fret-host"): [{
                        "name": "dockspace", "rename": "layout", "kind": kind,
                        "target": "cfg(windows)", "optional": True,
                    }]},
                    resolved={"fuzz/Cargo.toml": {"fret-fuzz": [self.edge("fret-host")]}},
                    package_paths={("fuzz/Cargo.toml", "fret-host"): "third-party/fret-host/Cargo.toml"},
                )
                self.assertEqual(status, 1)
                self.assertIn("third-party/fret-host/Cargo.toml: dockspace", stderr)

    def test_host_bans_raw_os_packages_even_when_renamed_or_target_specific(self):
        names = ("objc2", "objc2-app-kit", "objc2-foundation", "kqueue", "windows", "windows-core",
                 "windows-sys", "windows-registry", "winsafe", "clipboard-win", "wl-clipboard-rs",
                 "x11rb", "zbus", "objc2-core-foundation", "objc2-core-graphics", "objc2-io-surface",
                 "objc2-quartz-core")
        for kind in (None, "build", "dev"):
            with self.subTest(kind=kind):
                status, _, stderr, _ = self.report(dependencies={"fret-host": [
                    {"name": name, "rename": f"alias_{i}", "kind": kind, "target": "cfg(unix)"}
                    for i, name in enumerate(names)
                ]})
                self.assertEqual(status, 1)
                for name in names:
                    self.assertIn(f"crates/fret-host/Cargo.toml: raw OS dependency {name} belongs", stderr)

    def test_host_and_adapter_accept_windows_target_dependencies(self):
        target = 'cfg(target_os = "windows")'
        status, _, stderr, _ = self.report(dependencies={
            "fret-host": [{"name": "fret-platform-windows", "rename": "platform", "target": target}],
            "fret-platform-windows": [
                {"name": "windows", "target": target},
                {"name": "winsafe", "rename": "win_safe", "target": target},
            ],
        }, resolved={"Cargo.toml": {
            "fret-host": [self.edge("fret-platform-windows", alias="platform", target=target)],
            "fret-platform-windows": [self.edge("windows", target=target), self.edge("winsafe", target=target)],
            "windows": [self.edge("windows-core")],
            "windows-core": [self.edge("windows-implement")],
        }}, proc_macros=("windows-implement",))
        self.assertEqual(status, 0, stderr)

    def test_adapter_dependency_requires_the_exact_windows_target_and_normal_kind(self):
        windows = 'cfg(target_os = "windows")'
        for kind, target in (
            (None, None), (None, "cfg(windows)"), (None, "x86_64-pc-windows-msvc"),
            (None, 'cfg(any(target_os = "windows", unix))'), ("build", windows), ("dev", windows),
        ):
            with self.subTest(kind=kind, target=target):
                status, _, stderr, _ = self.report(dependencies={
                    "fret-host": [{"name": "fret-platform-windows", "kind": kind, "target": target}],
                })
                self.assertEqual(status, 1)
                self.assertIn(
                    f"crates/fret-host/Cargo.toml: fret-platform-windows is only allowed as a normal {windows} dependency",
                    stderr,
                )

    def test_only_the_host_manifest_can_depend_on_the_windows_adapter(self):
        edge = {"name": "fret-platform-windows", "rename": "adapter", "target": 'cfg(target_os = "windows")'}
        status, _, stderr, _ = self.report(
            dependencies={
                "fret-core": [edge],
                "fret-driver": [{**edge, "kind": "dev"}],
                "fret-lsp": [{**edge, "kind": "build"}],
                ("fuzz/Cargo.toml", "fret-host"): [edge],
            },
            resolved={"fuzz/Cargo.toml": {"fret-fuzz": [self.edge("fret-host")]}},
            package_paths={("fuzz/Cargo.toml", "fret-host"): "third-party/fret-host/Cargo.toml"},
        )
        self.assertEqual(status, 1)
        for path in (
            "crates/fret-core/Cargo.toml", "crates/fret-driver/Cargo.toml", "kits/fret-lsp/Cargo.toml",
            "third-party/fret-host/Cargo.toml",
        ):
            self.assertIn(f"{path}: fret-platform-windows is only allowed", stderr)

    def test_adapter_checks_dependencies_of_every_kind_and_target(self):
        status, _, stderr, _ = self.report(dependencies={"fret-platform-windows": [
            {"name": "fret-core", "kind": "dev"},
            {"name": "serde", "kind": "dev"},
            {"name": "windows-implement", "rename": "macros", "kind": "build"},
            {"name": "windows"},
            {"name": "winsafe", "kind": "dev", "target": "cfg(unix)"},
        ]})
        self.assertEqual(status, 1)
        self.assertIn("fret-platform-windows: disallowed internal dependencies ['fret-core']", stderr)
        self.assertIn("fret-platform-windows: forbidden external dependencies ['serde', 'windows-implement']", stderr)
        for name in ("windows", "winsafe"):
            self.assertIn(f'fret-platform-windows/Cargo.toml: {name} requires cfg(target_os = "windows")', stderr)

    def test_adapter_requires_its_own_unsafe_operation_lint(self):
        diagnostic = 'fret-platform-windows: expected local unsafe_op_in_unsafe_fn = "deny"'
        for lints in ({}, {"workspace": True}, {"rust": {"unsafe_op_in_unsafe_fn": "warn"}}):
            with self.subTest(lints=lints):
                status, _, stderr, _ = self.report(manifests={
                    "platform/fret-platform-windows/Cargo.toml": {"lints": lints},
                })
                self.assertEqual(status, 1)
                self.assertIn(diagnostic, stderr)
        status, _, stderr, _ = self.report(manifests={
            "crates/fret-host/Cargo.toml": {"lints": {"rust": {"unsafe_op_in_unsafe_fn": "deny"}}},
        })
        self.assertEqual(status, 1)
        self.assertIn('fret-host: expected unsafe_code = "forbid"', stderr)

    def test_desktop_ime_adapters_are_target_scoped_and_isolated(self):
        for os_name in ("macos", "linux"):
            name = f"fret-platform-{os_name}"
            edge = {"name": name, "target": f'cfg(target_os = "{os_name}")'}
            status, _, stderr, _ = self.report(dependencies={"fret-host": [edge]})
            self.assertEqual(status, 0, stderr)
            for consumer, bad in (("fret-host", dict(edge, target="cfg(unix)")),
                                  ("fret-host", dict(edge, kind="dev")), ("fret-core", edge)):
                _, _, stderr, _ = self.report(dependencies={consumer: [bad]})
                self.assertIn(f"{name} is only allowed", stderr)
            _, _, stderr, _ = self.report(dependencies={name: [{"name": "fret-core"}, {"name": "serde"}]},
                                        manifests={f"platform/{name}/Cargo.toml": {"lints": {}}})
            self.assertIn(f"{name}: disallowed internal dependencies", stderr)
            self.assertIn(f"{name}: forbidden external dependencies", stderr)
            self.assertIn(f'{name}: expected local unsafe_op_in_unsafe_fn = "deny"', stderr)

    def test_adapter_must_stay_in_platform_and_cannot_export_proc_macros(self):
        misplaced = "crates/fret-platform-windows/Cargo.toml"
        status, _, stderr, _ = self.report(
            manifests={misplaced: {"lints": {"rust": {"unsafe_op_in_unsafe_fn": "deny"}}}},
            package_paths={("Cargo.toml", "fret-platform-windows"): misplaced},
            proc_macros=("fret-platform-windows",),
        )
        self.assertEqual(status, 1)
        self.assertIn("fret-platform-windows: expected platform/fret-platform-windows/Cargo.toml", stderr)
        self.assertIn("fret-platform-windows: runtime crates cannot expose proc-macros", stderr)

    def test_direct_proc_macros_are_rejected_by_package_name(self):
        target = 'cfg(target_os = "windows")'
        status, _, stderr, _ = self.report(
            dependencies={
                "fret-host": [{"name": "windows-implement", "rename": "macros", "kind": "dev", "target": target}],
                "fret-data": [{"name": "windows-interface", "rename": "interfaces", "kind": "build", "target": target}],
                "fret-lsp": [{"name": "helper-macros", "rename": "helper", "kind": "dev"}],
            },
            resolved={"kits/Cargo.toml": {"fret-lsp": [self.edge("helper-macros", "dev", alias="helper")]}},
            proc_macros=("helper-macros",),
        )
        self.assertEqual(status, 1)
        self.assertIn("fret-host: forbidden direct proc-macro dependencies ['windows-implement']", stderr)
        self.assertIn("fret-data: forbidden direct proc-macro dependencies ['windows-interface']", stderr)
        self.assertIn("fret-lsp: forbidden direct proc-macro dependencies ['helper-macros']", stderr)

    def test_driver_rejects_a_transitive_windows_adapter(self):
        status, _, stderr, _ = self.report(resolved={"Cargo.toml": {
            "fret-driver": [self.edge("helper", "dev")],
            "helper": [self.edge("fret-platform-windows", alias="platform", target='cfg(target_os = "windows")')],
        }})
        self.assertEqual(status, 1)
        self.assertIn(
            "fret-driver: forbidden platform dependency chain: fret-driver -> helper -> fret-platform-windows", stderr,
        )

    def test_hostless_kit_cannot_reach_the_adapter_through_host(self):
        windows = 'cfg(target_os = "windows")'
        chain = "0 fret-fluent v1.0.0\n1 helper v1.0.0\n2 fret-host v1.0.0\n3 fret-platform-windows v1.0.0\n"
        for helper_target in (windows, "cfg(unix)"):
            with self.subTest(helper_target=helper_target):
                trees = {("fret-fluent", "all"): chain}
                if helper_target == windows:
                    trees[("fret-fluent", "x86_64-pc-windows-msvc")] = chain
                status, _, stderr, commands = self.report(resolved={"kits/Cargo.toml": {
                    "fret-fluent": [self.edge("helper", target=helper_target)],
                    "helper": [self.edge("fret-host")],
                    "fret-host": [self.edge("fret-platform-windows", target=windows)],
                }}, trees=trees)
                if helper_target == windows:
                    self.assertEqual(status, 1)
                    self.assertIn("fret-fluent -> helper -> fret-host -> fret-platform-windows", stderr)
                    self.assertTrue(any(
                        cmd[1] == "tree" and "--all-features" in cmd
                        and cmd[cmd.index("--package") + 1] == "fret-fluent"
                        for cmd in commands
                    ))
                else:
                    self.assertEqual(status, 0, stderr)

    def test_dockspace_host_is_private_to_the_bridge(self):
        for kind in (None, "dev", "build"):
            with self.subTest(kind=kind):
                edge = {"name": "dockspace_host", "rename": "bridge", "kind": kind, "target": "cfg(unix)"}
                status, _, stderr, _ = self.report(dependencies={"fret-host": [edge], "fret-core": [edge]})
                self.assertNotEqual(status, 0)
                for owner in ("fret-host", "fret-core"):
                    self.assertIn(f"crates/{owner}/Cargo.toml: dockspace_host may only", stderr)

    def test_upstream_dockspace_companion_edges(self):
        status, _, stderr, _ = self.report(
            dependencies={
                "fret-dockspace": [
                    {"name": "dockspace", "kind": None},
                    {"name": "dockspace_chrome", "kind": None},
                    {"name": "dockspace_host", "kind": None},
                ],
                ("kits/Cargo.toml", "dockspace_host"): [
                    {"name": "dockspace", "kind": None}, {"name": "dockspace_chrome", "kind": None},
                ],
                ("kits/Cargo.toml", "dockspace_chrome"): [{"name": "dockspace", "kind": None}],
            },
            resolved={
                "kits/Cargo.toml": {
                    "fret-dockspace": [self.edge("dockspace"), self.edge("dockspace_chrome"), self.edge("dockspace_host")],
                    "dockspace_host": [self.edge("dockspace"), self.edge("dockspace_chrome")],
                    "dockspace_chrome": [self.edge("dockspace")],
                }
            },
            package_paths={
                ("kits/Cargo.toml", "dockspace_host"): "third-party/dockspace_host/Cargo.toml",
                ("kits/Cargo.toml", "dockspace_chrome"): "third-party/dockspace_chrome/Cargo.toml",
            },
        )
        self.assertEqual(status, 0, stderr)

    def test_chrono_is_rejected_in_manifests_and_all_workspace_locks(self):
        status, _, stderr, _ = self.report(
            dependencies={"fret-data": [
                {"name": "chrono", "rename": "calendar", "kind": "dev", "target": "cfg(windows)"},
            ]},
            manifests={
                "kits/Cargo.toml": {"workspace": {"dependencies": {"calendar": {"package": "chrono"}}}},
                **{path: {"package": [{"name": "chrono"}]} for path in (
                    "Cargo.lock", "kits/Cargo.lock", "fuzz/Cargo.lock",
                )},
            },
        )
        self.assertEqual(status, 1)
        for path in ("crates/fret-data/Cargo.toml", "kits/Cargo.toml", "Cargo.lock", "kits/Cargo.lock", "fuzz/Cargo.lock"):
            with self.subTest(path=path):
                self.assertIn(f"\n  - {path}: chrono", stderr)

    def test_chrono_is_rejected_in_aliased_patches_and_unused_lock_entries(self):
        patch_table = {"patch": {"crates-io": {"calendar": {"package": "chrono", "path": "vendor/calendar"}}}}
        taffy_table = {"dependencies": {"taffy": {"version": "0.16", "default-features": False, "features": ["std", "flexbox", "grid", "calc"]}}}
        status, _, stderr, _ = self.report(manifests={
            "Cargo.toml": {"workspace": taffy_table, **patch_table},
            "kits/fret-grid/Cargo.toml": {"lints": {"rust": {"unsafe_code": "forbid"}}, **patch_table},
            "kits/Cargo.lock": {"patch": {"unused": [{"name": "chrono"}]}},
        })
        self.assertEqual(status, 1)
        self.assertIn("\n  - Cargo.toml: chrono", stderr)
        self.assertIn("kits/fret-grid/Cargo.toml: chrono", stderr)
        self.assertIn("kits/Cargo.lock: chrono", stderr)

    def test_syntax_has_no_dependencies_including_dev_and_build(self):
        for kind in (None, "build", "dev"):
            for name in ("fret-core", "serde"):
                with self.subTest(kind=kind, name=name):
                    status, _, stderr, _ = self.report(dependencies={
                        "fret-syntax": [{"name": name, "kind": kind}],
                    })
                    self.assertEqual(status, 1)
                    self.assertIn("fret-syntax:", stderr)
                    self.assertIn(name, stderr)

    def test_retired_dock_is_rejected_before_kind_filtering(self):
        for kind in (None, "build", "dev"):
            with self.subTest(kind=kind):
                status, _, stderr, _ = self.report(dependencies={"fret-core": [{
                    "name": "fret-dock", "rename": "layout", "kind": kind,
                    "target": "cfg(windows)", "optional": True,
                }]})
                self.assertEqual(status, 1)
                self.assertIn("crates/fret-core/Cargo.toml: fret-dock", stderr)

    def test_transitive_declarations_ban_retired_dock_and_allow_third_party_test_dependencies(self):
        for name, expected in (("chrono", 0), ("fret-dock", 1)):
            with self.subTest(name=name):
                status, _, stderr, _ = self.report(
                    dependencies={"helper": [{"name": name, "kind": "dev"}]},
                    resolved={"fuzz/Cargo.toml": {"fret-fuzz": [self.edge("helper")]}},
                    package_paths={("fuzz/Cargo.toml", "helper"): "vendor/helper/Cargo.toml"},
                )
                self.assertEqual(status, expected, stderr)
                if expected:
                    self.assertIn("vendor/helper/Cargo.toml: fret-dock", stderr)

    def test_retired_dock_is_rejected_in_every_product_lockfile(self):
        for lockfile in ("Cargo.lock", "kits/Cargo.lock", "fuzz/Cargo.lock"):
            with self.subTest(lockfile=lockfile):
                status, _, stderr, _ = self.report(manifests={lockfile: {"package": [
                    {"name": "helper", "dependencies": ["fret-dock"]}, {"name": "fret-dock"},
                ]}})
                self.assertEqual(status, 1)
                self.assertIn(f"{lockfile}: fret-dock", stderr)

    def test_dependency_and_patch_aliases_can_match_forbidden_package_names(self):
        status, _, stderr, _ = self.report(
            dependencies={"fret-data": [
                {"name": "calendar", "rename": "chrono", "kind": "dev"},
                {"name": "layout", "rename": "dockspace", "kind": "dev"},
                {"name": "layout", "rename": "fret-dock", "kind": "dev"},
            ]},
            manifests={"Cargo.toml": {
                "workspace": {"dependencies": {"taffy": {"version": "0.16", "default-features": False, "features": ["std", "flexbox", "grid", "calc"]}}},
                "patch": {"crates-io": {
                "chrono": {"package": "calendar", "path": "vendor/calendar"},
            }}}},
        )
        self.assertEqual(status, 0, stderr)

    def test_locked_resolution_is_limited_to_product_workspaces(self):
        status, _, stderr, commands = self.report(manifests={
            "benches/fret-bench/Cargo.toml": {
                "dependencies": {"chrono": "0.4"},
                "patch": {"crates-io": {"calendar": {"package": "chrono"}}},
            },
            "benches/fret-bench/Cargo.lock": {
                "package": [{"name": "chrono"}, {"name": "fret-dock"}],
                "patch": {"unused": [{"name": "chrono"}]},
            },
        })
        self.assertEqual(status, 0, stderr)
        self.assertEqual(
            [command[-1] for command in commands if command[:2] == ["cargo", "metadata"]
             and "--all-features" in command and "--no-deps" not in command and "--locked" in command],
            ["Cargo.toml", "kits/Cargo.toml", "fuzz/Cargo.toml"],
        )

    def test_explicit_offline_covers_metadata_and_dependency_trees(self):
        status, _, stderr, commands = self.report(offline="true")
        self.assertEqual(status, 0, stderr)
        self.assertEqual({command[1] for command in commands}, {"metadata", "tree"})
        self.assertTrue(all("--offline" in command for command in commands))

    def test_compiler_leakage_in_default_normal_dependencies_is_rejected(self):
        target = "x86_64-pc-windows-msvc"
        leaks = {
            (root, platform, "normal"): tree
            for root, tree in (
                ("fret-data", "0 fret-data v0.1.0\n1 fret-syntax v0.1.0\n"),
                ("fret-fluent", "0 fret-fluent v0.1.0\n1 fret-data v0.1.0\n2 toml v1.0.0\n"),
                ("fret-ffi", "0 fret-ffi v0.1.0\n1 fret-base v0.1.0\n2 fret-compiler v0.1.0\n"),
            )
            for platform in ("all", target)
        }
        status, _, stderr, commands = self.report(trees=leaks)
        self.assertEqual(status, 1)
        for manifest, chain in (
            ("Cargo.toml", "fret-data -> fret-syntax"),
            ("kits/Cargo.toml", "fret-fluent -> fret-data -> toml"),
            ("ffi/fret-ffi/Cargo.toml", "fret-ffi -> fret-base -> fret-compiler"),
        ):
            self.assertIn(f"{manifest}: compiler leakage in default normal dependencies for {target}: {chain}", stderr)
        normal = [command for command in commands if "--edges" in command
                  and command[command.index("--edges") + 1] == "normal" and "fret-editor-core" not in command]
        self.assertTrue(all("--all-features" not in command and "--no-default-features" not in command
                            for command in normal))
        self.assertEqual({
            (command[command.index("--manifest-path") + 1], command[command.index("--package") + 1])
            for command in normal
        }, {
            *(('Cargo.toml', root) for root in ('fret-data', 'fret-base', 'fret-driver', 'fret-devtools', 'fret-inspector', 'fret-host')),
            *(('kits/Cargo.toml', root) for root in ('fret-fluent', 'fret-dockspace', 'fret-dopesheet', 'fret-grid', 'fret-table',
                                                  'fret-datetime', 'fret-editor', 'fret-rich-editor', 'fret-game', 'fret-graph', 'fret-timeline',
                                                  'fret-ui-assets')),
            ("ffi/fret-ffi/Cargo.toml", "fret-ffi"),
        })

    def test_host_default_features_reject_dev_only_and_compiler_dependencies(self):
        target = "x86_64-unknown-linux-gnu"
        for dep, kind in (("notify", "dev-only"), ("fret-devtools", "dev-only"), ("fret-compiler", "compiler")):
            with self.subTest(dep=dep):
                tree = f"0 fret-host v0.1.0\n1 {dep} v0.1.0\n"
                status, _, stderr, _ = self.report(trees={
                    ("fret-host", "all", "normal"): tree,
                    ("fret-host", target, "normal"): tree,
                })
                self.assertEqual(status, 1)
                self.assertIn(
                    f"Cargo.toml: {kind} leakage in default normal dependencies for {target}: fret-host -> {dep}",
                    stderr,
                )

    def test_compiler_leakage_ignores_edges_on_mutually_exclusive_platforms(self):
        status, _, stderr, commands = self.report(trees={
            ("fret-data", "all", "normal"): "0 fret-data v0.1.0\n1 shared v1.0.0\n2 toml v1.0.0\n",
            ("fret-data", "x86_64-pc-windows-msvc", "normal"): "0 fret-data v0.1.0\n1 shared v1.0.0\n",
            ("fret-data", "x86_64-unknown-linux-gnu", "normal"): "0 fret-data v0.1.0\n",
        })
        self.assertEqual(status, 0, stderr)
        confirmed = {
            command[command.index("--target") + 1]
            for command in commands if "--package" in command and "--edges" in command
            and command[command.index("--package") + 1] == "fret-data"
            and command[command.index("--edges") + 1] == "normal"
        }
        self.assertTrue({"all", *check_boundaries.CI_TARGETS} <= confirmed)

    def test_compiler_leakage_check_excludes_dev_and_build_dependencies(self):
        status, _, stderr, _ = self.report(
            dependencies={"fret-base": [{"name": "fret-compiler", "kind": "dev"}]},
            trees={("fret-base", "all", "normal,build"): "0 fret-base v0.1.0\n1 toml v1.0.0\n"},
        )
        self.assertEqual(status, 0, stderr)

    def test_network_failure_retries_the_same_query_offline(self):
        for query, diagnostic in (
            ("metadata", "error: failed to get a dependency\n\nCaused by:\n  [6] Could not resolve hostname"),
            ("tree", "error: failed to download a package\n\nCaused by:\n  [28] Timeout was reached"),
            ("metadata", "fatal: unable to access 'https://example.com/': Could not resolve host: example.com\n"),
        ):
            with self.subTest(query=query, diagnostic=diagnostic):
                status, _, stderr, commands = self.report(cargo_errors={
                    (query, "Cargo.toml", False): diagnostic,
                })
                self.assertEqual(status, 0, stderr)
                retry_index = next(index for index, command in enumerate(commands) if "--offline" in command)
                initial = commands[retry_index - 1]
                retry = commands[retry_index]
                self.assertEqual(initial[:2], ["cargo", query])
                self.assertEqual(initial, [argument for argument in retry if argument != "--offline"])
                self.assertTrue(all("--offline" in command for command in commands[retry_index:]))

    def test_metadata_errors_remain_fatal_without_an_offline_retry(self):
        for diagnostic in (
            "error: cannot update the lock file because --locked was passed",
            "warning: spurious network error (3 tries remaining): [6] Could not resolve hostname\n"
            "error: failed to parse manifest",
            "error: failed to select a version for the requirement `foo = \"^1\"`",
            "error: failed to get `foo` as a dependency\n\nCaused by:\n  revision abc not found",
        ):
            with self.subTest(diagnostic=diagnostic):
                status, _, stderr, commands = self.report(cargo_errors={
                    ("metadata", "Cargo.toml", False): diagnostic,
                })
                self.assertEqual(status, 1)
                self.assertIn(diagnostic, stderr)
                self.assertFalse(any("--offline" in command for command in commands))

    def test_cold_offline_cache_fails_the_boundary_check(self):
        status, _, stderr, commands = self.report(cargo_errors={
            ("metadata", "Cargo.toml", False): "error: failed to get a dependency\n  [7] Could not connect to server",
            ("metadata", "Cargo.toml", True): "error: no matching package named `foo` found in offline mode",
        })
        self.assertEqual(status, 1)
        self.assertIn("no matching package named `foo` found in offline mode", stderr)
        self.assertEqual(len([
            command for command in commands
            if command[:2] == ["cargo", "metadata"] and command[-1] == "Cargo.toml"
        ]), 2)

    @staticmethod
    def edge(package, kind=None, *, alias=None, target=None):
        return {"pkg": package, "name": alias or package, "dep_kinds": [{"kind": kind, "target": target}]}

    def test_cpu_host_ignores_unrelated_workspace_and_dev_edges(self):
        meta = {
            "packages": [{"id": name, "name": name} for name in ("fret-host", "fret-wgpu", "naga", "helper")],
            "workspace_members": ["fret-host", "fret-wgpu"],
            "resolve": {"nodes": [
                {"id": "fret-host", "deps": [self.edge("fret-wgpu", "dev"), self.edge("helper")]},
                {"id": "fret-wgpu", "deps": [self.edge("naga")]},
                {"id": "naga", "deps": []},
                {"id": "helper", "deps": []},
            ]},
        }
        check = check_boundaries.resolved_dependency_chain
        self.assertIsNone(check(meta, "fret-host", {"fret-wgpu"}, {"wgpu", "naga"}))
        meta["resolve"]["nodes"][-1]["deps"] = [self.edge("naga", "build", alias="shader")]
        self.assertEqual(check(meta, "fret-host", {"fret-wgpu"}, {"wgpu", "naga"}), "fret-host -> helper -> naga")

    def test_native_window_imports_are_confined_to_the_shell(self):
        host = check_boundaries.ROOT / "crates/fret-host/src"
        errors = []
        check_boundaries.check_host_sources({
            host / "driver_core/input.rs": "use ::r#winit::{event};",
            host / "surface/gpu.rs": "#[cfg(test)] use winit_core::window::Window;",
            host / "driver_core/clock.rs": 'const LABEL: &str = "winit"; // winit::Window',
            host / "shell/input.rs": "use winit::event;",
        }, errors)
        self.assertEqual(len(errors), 2, errors)
        self.assertIn("driver_core/input.rs:1", errors[0])
        self.assertIn("surface/gpu.rs:1", errors[1])

    def test_inner_host_layers_cannot_include_or_import_shell_implementations(self):
        host = check_boundaries.ROOT / "crates/fret-host/src"
        errors = []
        check_boundaries.check_host_sources({
            host / "surface/gpu.rs": "use crate::{session as platform, HostBackend};",
            host / "driver_core/input.rs": '#[path = "../shell/input.rs"] mod platform;',
            host / "shell/mod.rs": "use fret_core::{__private, UiTree};",
            host / "shell/input.rs": 'include!("../../../../fret-core/src/lib.rs");',
        }, errors)
        self.assertEqual(len(errors), 4, errors)

    def test_cpu_host_and_starter_check_platform_filtered_normal_and_build_edges(self):
        starter = "examples/settings-starter/Cargo.toml"
        status, _, stderr, commands = self.report(resolved={
            ("Cargo.toml", "backend-cpu"): {"fret-host": [self.edge("wgpu-core", "build")]},
            ("Cargo.toml", "host-cpu"): {"fret": [self.edge("fret-devtools")]},
            (starter, "backend-cpu"): {"fret-settings-starter": [self.edge("naga")]},
        })
        self.assertEqual(status, 1)
        self.assertIn("fret-host -> wgpu-core", stderr)
        self.assertIn("fret -> fret-devtools", stderr)
        self.assertIn("fret-settings-starter -> naga", stderr)
        queries = [command for command in commands if command[1] == "metadata" and "--no-default-features" in command]
        self.assertEqual(len(queries), 4 * len(check_boundaries.CI_TARGETS))
        self.assertTrue(all("--filter-platform" in command for command in queries))

    def test_minimal_closure_ignores_dev_edges_and_allows_platform_support(self):
        status, _, stderr, _ = self.report(resolved={"Cargo.toml": {
            "fret-core": [self.edge("windows-sys"), self.edge("codec", "dev")],
            "windows-sys": [self.edge("syn", "build"), self.edge("winit", "dev")],
            "codec": [self.edge("metal")],
            "fret-host": [self.edge("wgpu")],
        }}, trees={
            ("fret-core", "all"): "0 fret-core v1.0.0\n1 windows-sys v1.0.0\n2 syn v1.0.0 (proc-macro)\n",
        })
        self.assertEqual(status, 0, stderr)

    def test_minimal_closure_reports_build_and_target_edges_by_package_name(self):
        for forbidden in ("winit", "wgpu-core", "accesskit_macos", "bevy_ecs", "godot-core", "fret-platform-windows"):
            with self.subTest(forbidden=forbidden):
                chain = f"0 fret-dockspace v1.0.0\n1 codec v1.0.0\n2 {forbidden} v1.0.0\n"
                status, _, stderr, _ = self.report(resolved={"kits/Cargo.toml": {
                    "fret-dockspace": [self.edge("codec", target="cfg(windows)")],
                    "codec": [self.edge(forbidden, "build", alias="platform")],
                }}, trees={
                    ("fret-dockspace", "all"): chain,
                    ("fret-dockspace", "x86_64-pc-windows-msvc"): chain,
                })
                self.assertEqual(status, 1)
                self.assertIn(f"fret-dockspace -> codec -> {forbidden}", stderr)

    def test_lsp_has_a_separate_denylist(self):
        for forbidden, target in (
            ("fret-cpu", "x86_64-unknown-linux-gnu"), ("fret-platform-windows", "x86_64-pc-windows-msvc"),
        ):
            with self.subTest(forbidden=forbidden):
                chain = f"0 fret-lsp v1.0.0\n1 helper v1.0.0\n2 {forbidden} v1.0.0\n"
                status, _, stderr, _ = self.report(resolved={"kits/Cargo.toml": {
                    "fret-lsp": [self.edge("helper")],
                    "helper": [self.edge(forbidden, "build")],
                }}, trees={("fret-lsp", "all"): chain, ("fret-lsp", target): chain})
                self.assertEqual(status, 1)
                self.assertIn(f"fret-lsp -> helper -> {forbidden}", stderr)

    def test_headless_tooling_has_no_transitive_png_codec(self):
        chain = "0 fret-tooling v1.0.0\n1 helper v1.0.0\n2 png v1.0.0\n"
        status, _, stderr, _ = self.report(trees={
            ("fret-tooling", "all"): chain,
            ("fret-tooling", "wasm32-unknown-unknown"): chain,
        })
        self.assertEqual(status, 1)
        self.assertIn("fret-tooling -> helper -> png", stderr)

    def test_tooling_can_parse_compiler_manifests_without_host_dependencies(self):
        allowed = [{"name": name, "kind": None} for name in ("fret-compiler", "toml")]
        status, _, stderr, _ = self.report(dependencies={"fret-tooling": allowed})
        self.assertEqual(status, 0, stderr)
        for name in ("fret-host", "wgpu"):
            with self.subTest(name=name):
                status, _, stderr, _ = self.report(dependencies={
                    "fret-tooling": [*allowed, {"name": name, "kind": None}],
                })
                self.assertEqual(status, 1)
                self.assertIn(name, stderr)

    def test_closures_ignore_features_enabled_by_other_workspace_members(self):
        for manifest, root, other, forbidden in (
            ("Cargo.toml", "fret-core", "fret-host", "wgpu"),
            ("kits/Cargo.toml", "fret-lsp", "fret-cli", "fret-cpu"),
        ):
            with self.subTest(root=root):
                status, _, stderr, commands = self.report(resolved={manifest: {
                    root: [self.edge("shared")], other: [self.edge("shared")],
                    "shared": [self.edge(forbidden)],
                }}, trees={(root, "all"): f"0 {root} v1.0.0\n1 shared v1.0.0\n"})
                self.assertEqual(status, 0, stderr)
                self.assertEqual(
                    {command[command.index("--package") + 1] for command in commands
                     if command[1] == "tree" and command[command.index("--edges") + 1] == "normal,build"},
                    check_boundaries.MINIMAL_ROOTS | {"fret-lsp", "fret-tooling", "fret-rich-doc", "fret-editor-core", "fret-editor-ai", "fret-editor-diff", "fret-editor-lsp"},
                )

    def test_closures_do_not_join_mutually_exclusive_target_edges(self):
        status, _, stderr, _ = self.report(resolved={"Cargo.toml": {
            "fret-core": [self.edge("codec", target="cfg(unix)")],
            "codec": [self.edge("winit", target="cfg(windows)")],
        }}, trees={
            ("fret-core", "all"): "0 fret-core v1.0.0\n1 codec v1.0.0\n2 winit v1.0.0\n",
            ("fret-core", "x86_64-unknown-linux-gnu"): "0 fret-core v1.0.0\n1 codec v1.0.0\n",
        })
        self.assertEqual(status, 0, stderr)

    def test_closure_checks_targets_outside_the_ci_matrix(self):
        chain = "0 fret-base v1.0.0\n1 codec v1.0.0\n2 winit v1.0.0\n"
        status, _, stderr, _ = self.report(trees={
            ("fret-base", "all"): chain,
            ("fret-base", "riscv64gc-unknown-linux-gnu"): chain,
        })
        self.assertEqual(status, 1)
        self.assertIn("fret-base -> codec -> winit", stderr)
        self.assertIn("riscv64gc-unknown-linux-gnu", stderr)

    def test_unregistered_wgsl_file_is_rejected(self):
        with patch.object(
            check_boundaries,
            "BUILTIN_WGSL_MANIFEST",
            check_boundaries.BUILTIN_WGSL_MANIFEST - {"src/shaders/glyph.wgsl"},
        ):
            status, stdout, stderr, _ = self.report()
        self.assertEqual(status, 1)
        self.assertIn("WGSL manifest", stdout)
        self.assertIn("[FAILED]", stdout)
        self.assertIn("unregistered .wgsl files ['src/shaders/glyph.wgsl']", stderr)

    def test_taffy_encapsulation_manifest_and_source_edge_cases(self):
        good_root = {
            "workspace": {
                "dependencies": {
                    "taffy": {
                        "version": "0.16",
                        "default-features": False,
                        "features": ["std", "flexbox", "grid", "calc"],
                    }
                }
            }
        }
        # Clean root + comments/plain identifiers/cfg(test) items pass.
        clean_errors = []
        check_boundaries.check_taffy_encapsulation(
            good_root,
            {
                check_boundaries.ROOT / "crates" / "fret-core" / "src" / "lib.rs": (
                    "// pub use taffy::style::Direction;\n"
                    "pub(crate) use taffy::style::Direction as TaffyDir;\n"
                ),
                check_boundaries.ROOT / "crates" / "fret-data" / "src" / "ok.rs": (
                    "#[cfg(test)]\nmod tests { use taffy::style::Direction; }\n"
                    "fn taffy() -> usize { 1 }\n"
                ),
            },
            clean_errors,
            core_manifest={"dependencies": {"taffy": {"workspace": True, "features": ["content_size"]}}},
        )
        self.assertEqual(clean_errors, [])

        # Missing taffy, exact pins (including spaced/compound), string shorthand, default-features, and forbidden features.
        for label, root, core, expected_sub in (
            ("missing", {"workspace": {}}, None, "normal semver requirement"),
            ("exact_pin", {"workspace": {"dependencies": {"taffy": {"version": "=0.16.1", "default-features": False}}}}, None, "not an exact '=' pin"),
            ("spaced_exact", {"workspace": {"dependencies": {"taffy": {"version": " =0.16.1", "default-features": False}}}}, None, "not an exact '=' pin"),
            ("compound_exact", {"workspace": {"dependencies": {"taffy": {"version": ">=0.16, =0.16.1", "default-features": False}}}}, None, "not an exact '=' pin"),
            ("string_shorthand", {"workspace": {"dependencies": {"taffy": "0.16"}}}, None, "default-features = false"),
            ("default_features_true", {"workspace": {"dependencies": {"taffy": {"version": "0.16", "default-features": True}}}}, None, "default-features = false"),
            ("root_taffy_tree", {"workspace": {"dependencies": {"taffy": {"version": "0.16", "default-features": False, "features": ["taffy_tree"]}}}}, None, "taffy_tree"),
            ("root_block_layout", {"workspace": {"dependencies": {"taffy": {"version": "0.16", "default-features": False, "features": ["block_layout"]}}}}, None, "block_layout"),
            ("member_forbidden", good_root, {"dependencies": {"taffy": {"workspace": True, "features": ["block_layout"]}}}, "crates/fret-core/Cargo.toml"),
            ("member_string", good_root, {"dependencies": {"taffy": "=0.16.1"}}, "not use an exact '=' pin"),
            ("member_target_alias", good_root, {"target": {"cfg(unix)": {"dependencies": {"layout_eng": {"package": "taffy", "version": "0.16", "default-features": False, "features": ["taffy_tree"]}}}}}, "taffy_tree"),
        ):
            with self.subTest(case=label):
                errs = []
                check_boundaries.check_taffy_encapsulation(root, {}, errs, core_manifest=core)
                self.assertTrue(any(expected_sub in e for e in errs), f"{label}: {errs}")

        # Direct non-dev taffy dependency in another crate (including alias/target) is rejected.
        other_errs = []
        check_boundaries.check_taffy_encapsulation(
            good_root,
            {},
            other_errs,
            other_manifests={
                "crates/fret-data/Cargo.toml": {
                    "target": {"cfg(all())": {"dependencies": {"solver": {"package": "taffy", "version": "0.16"}}}}
                }
            },
        )
        self.assertEqual(len(other_errs), 1, other_errs)
        self.assertIn("direct taffy dependency is allowed only inside crates/fret-core", other_errs[0])

        # Grouped Direction & non-Direction re-exports, extern fn under #[cfg(all(test))], grouped `use {taffy as solver};`, and production usage after #[cfg(test)].
        src_errs = []
        check_boundaries.check_taffy_encapsulation(
            good_root,
            {
                check_boundaries.ROOT / "crates" / "fret-core" / "src" / "layout.rs": (
                    "#[cfg(all(test))]\nextern \"C\" fn helper() {}\n"
                    "pub use taffy::style::{Direction, Display};\n"
                    "pub use taffy::Layout;\n"
                ),
                check_boundaries.ROOT / "ffi" / "fret-ffi" / "src" / "leak.rs": (
                    "#[cfg(test)]\nmod t {}\n"
                    "pub fn leak() { let _ = taffy::style::Direction::Ltr; }\n"
                ),
                check_boundaries.ROOT / "crates" / "fret-data" / "src" / "grouped.rs": (
                    "use {taffy as solver};\n"
                ),
            },
            src_errs,
        )
        self.assertEqual(len(src_errs), 4, src_errs)
        self.assertTrue(any("do not re-export taffy::style::Direction" in e for e in src_errs))
        self.assertTrue(any("do not publicly re-export taffy items from fret-core" in e for e in src_errs))
        self.assertTrue(any("ffi/fret-ffi/src/leak.rs:3: taffy must remain encapsulated" in e for e in src_errs))
        self.assertTrue(any("crates/fret-data/src/grouped.rs:1: taffy must remain encapsulated" in e for e in src_errs))

    def test_official_library_externs_rejects_reusable_modules_and_allows_galleries(self):
        clean: list[str] = []
        check_boundaries.check_official_library_externs(
            clean,
            {
                check_boundaries.ROOT / "registries/fret-ui-app/src/components/button.fret": (
                    "@fret(1)\n"
                    "// extern readonly ignored_comment: String = \"a.b\"\n"
                    "/* extern readonly ignored_block: String = \"a.b\" */\n"
                    "export component Button(label: String = \"extern\") {}\n"
                ),
                check_boundaries.ROOT / "registries/fret-ui-app/src/gallery.fret": (
                    "@fret(1)\nextern readonly demo_key: String? = \"showcase.demo\"\n"
                ),
                check_boundaries.ROOT / "kits/fret-ui-assets/assets/fret-ui-studio/src/gallery.fret": (
                    "@fret(1)\nextern readonly studio_key: String? = \"studio.demo\"\n"
                ),
            },
        )
        self.assertEqual(clean, [])

        bad: list[str] = []
        check_boundaries.check_official_library_externs(
            bad,
            {
                check_boundaries.ROOT / "registries/fret-ui-app/src/components/widget.fret": (
                    "@fret(1)\n"
                    "extern readonly leaked: String? = \"app.secret\"\n"
                    "export(package) extern mut_key: Int = \"app.count\"\n"
                ),
                check_boundaries.ROOT / "kits/fret-ui-assets/assets/fret-ui-studio/src/components/panel.fret": (
                    "@fret(1)\n"
                    "export extern panel_flag: Bool = \"studio.flag\"\n"
                ),
            },
        )
        self.assertEqual(len(bad), 3, bad)
        self.assertTrue(any("registries/fret-ui-app/src/components/widget.fret:2:" in e for e in bad))
        self.assertTrue(any("registries/fret-ui-app/src/components/widget.fret:3:" in e for e in bad))
        self.assertTrue(
            any("kits/fret-ui-assets/assets/fret-ui-studio/src/components/panel.fret:2:" in e for e in bad)
        )

    def test_user_facing_naming_allows_product_copy_and_rejects_internal_jargon(self):
        root = check_boundaries.ROOT
        clean: list[str] = []
        check_boundaries.check_user_facing_naming(
            {
                root / "registries/stories/src/app/billing_and_audio.fret": dedent(
                    '''\
                    // fret-story {"schema": 1, "title": "Billing plans and audio waveform controls", "symbols": [], "viewport": [960, 640]}
                    @fret(1)
                    @story("app.billing-and-audio")
                    // Regular comment mentioning Plan 91 and Wave E2 is ignored.
                    /* Block comment mentioning studio.compound-s1 is ignored. */
                    export component BillingPlan() {
                        col(key: "wave_energy") {
                            text("Pro plan")
                            text("Starter plan")
                            text("Upgrade plan")
                            text("Billing plan")
                            text("Audio waveform")
                            text("Sine wave")
                            text("Audio wave")
                            text("Wave Height")
                            text("wave(0.8, 0.5, 5)")
                        }
                    }
                    export component AudioWaveform() {}
                    '''
                ),
                root / "registries/stories/src/index.fret": dedent(
                    '''\
                    @fret(1)
                    export { Story as AppCompoundDisclosureAndSelection } from "./app/compound_disclosure_and_selection.fret"
                    export { Story as StudioCompoundSceneWorkbench } from "./studio/compound_scene_workbench.fret"
                    export { Story as GameCompoundCombatHud } from "./game/compound_combat_hud.fret"
                    '''
                ),
                root / "registries/fret-ui-game/src/index.fret": (
                    '@fret(1)\nexport import "./components/compound/g1.fret"\n'
                ),
                root / "examples/phantom_hud.fret": (
                    '@fret(1)\nexport component Demo() { text("Launch plan", text_effect: "wave(0.8, 0.5, 5)") }\n'
                ),
                root / "site/demos/audio_wave.fret": (
                    '@fret(1)\nexport component AudioDemo() { text("Audio waveform") }\n'
                ),
                # Non-user-facing locations (plans, tests) are intentionally outside scope.
                root / "docs/plans/plan-91.md": "Plan 91 Wave E2 studio.compound-s1\n",
                root / "crates/fret-base/tests/controls/compound_wave_d.rs": 'const S: &str = "Wave E2";\n',
            },
            clean,
        )
        self.assertEqual(clean, [])

        bad: list[str] = []
        check_boundaries.check_user_facing_naming(
            {
                root / "registries/stories/src/app/compound_wave_e2.fret": dedent(
                    '''\
                    // fret-story {"schema": 1, "title": "Compound App primitives wave E2", "symbols": [], "viewport": [960, 640]}
                    @fret(1)
                    @story("app.compound-wave-e2")
                    export component WaveE2Panel() {
                        text("Wave E2")
                        text("Plan 91")
                    }
                    '''
                ),
                root / "registries/stories/src/studio/compound_s1.fret": dedent(
                    '''\
                    // fret-story {"schema": 1, "title": "Plan 85 workbench", "symbols": [], "viewport": [960, 640]}
                    @fret(1)
                    @story("studio.compound-s1")
                    export component Plan91Scene() {
                        text("studio.compound-s1")
                    }
                    '''
                ),
                root / "registries/stories/src/index.fret": dedent(
                    '''\
                    @fret(1)
                    export { Story as AppCompoundWaveE2 } from "./app/release.fret"
                    export { Story as StudioCompoundS1 } from "./studio/scene.fret"
                    export { Story as GameCompoundG2 } from "./game/tactics.fret"
                    '''
                ),
                root / "registries/stories/fret.toml": (
                    '[exports]\n"./app/compound_wave_e2.fret" = "src/app/compound_wave_e2.fret"\n'
                ),
                root / "examples/plan91_demo.fret": (
                    '@fret(1)\nexport component Demo() { text("Wave D showcase") }\n'
                ),
                root / "registries/stories/src/app/s1.fret": dedent(
                    '''\
                    // fret-story {"schema": 1, "title": "S1 workbench", "symbols": [], "viewport": [960, 640]}
                    @fret(1)
                    @story("app.s1")
                    export component S1Panel() {
                        text("G2 HUD")
                    }
                    '''
                ),
                root / "crates/fret-host/examples/gallery/inspector.fret": (
                    '@fret(1)\nexport component StoryInspector() { text("Plan 91") }\n'
                ),
                root / "site/demos/wave_e1.fret": (
                    '@fret(1)\nexport component Demo() { text("Plan 92 preview") }\n'
                ),
            },
            bad,
        )
        expected_substrings = [
            "registries/stories/src/app/compound_wave_e2.fret: internal planning label 'compound_wave_e2' in filename",
            "registries/stories/src/app/compound_wave_e2.fret:1: internal planning label 'wave E2' in // fret-story title",
            "registries/stories/src/app/compound_wave_e2.fret:3: internal planning label 'compound-wave-e2' in @story('app.compound-wave-e2')",
            "registries/stories/src/app/compound_wave_e2.fret:4: internal planning label 'WaveE2' in exported symbol 'WaveE2Panel'",
            "registries/stories/src/app/compound_wave_e2.fret:5: internal planning label 'Wave E2' in string literal",
            "registries/stories/src/app/compound_wave_e2.fret:6: internal planning label 'Plan 91' in string literal",
            "registries/stories/src/app/s1.fret: internal planning label 's1' in filename",
            "registries/stories/src/app/s1.fret:1: internal planning label 'S1' in // fret-story title",
            "registries/stories/src/app/s1.fret:3: internal planning label 's1' in @story('app.s1')",
            "registries/stories/src/app/s1.fret:4: internal planning label 'S1' in exported symbol 'S1Panel'",
            "registries/stories/src/app/s1.fret:5: internal planning label 'G2' in string literal",
            "registries/stories/src/studio/compound_s1.fret: internal planning label 'compound_s1' in filename",
            "registries/stories/src/studio/compound_s1.fret:1: internal planning label 'Plan 85' in // fret-story title",
            "registries/stories/src/studio/compound_s1.fret:3: internal planning label 'compound-s1' in @story('studio.compound-s1')",
            "registries/stories/src/studio/compound_s1.fret:4: internal planning label 'Plan91' in exported symbol 'Plan91Scene'",
            "registries/stories/src/studio/compound_s1.fret:5: internal planning label 'compound-s1' in string literal",
            "registries/stories/src/index.fret:2: internal planning label 'CompoundWaveE2' in exported symbol 'AppCompoundWaveE2'",
            "registries/stories/src/index.fret:3: internal planning label 'CompoundS1' in exported symbol 'StudioCompoundS1'",
            "registries/stories/src/index.fret:4: internal planning label 'CompoundG2' in exported symbol 'GameCompoundG2'",
            "registries/stories/fret.toml: internal planning label 'compound_wave_e2' in [exports] entry",
            "crates/fret-host/examples/gallery/inspector.fret:2: internal planning label 'Plan 91' in string literal",
            "examples/plan91_demo.fret: internal planning label 'plan91' in filename",
            "examples/plan91_demo.fret:2: internal planning label 'Wave D' in string literal",
            "site/demos/wave_e1.fret: internal planning label 'wave_e1' in filename",
            "site/demos/wave_e1.fret:2: internal planning label 'Plan 92' in string literal",
        ]
        for expected in expected_substrings:
            self.assertTrue(any(expected in err for err in bad), f"missing {expected!r} in:\n" + "\n".join(bad))
        self.assertEqual(len(bad), len(expected_substrings), "\n".join(bad))

    def test_rich_editor_gpu_check_matches_ci(self):
        import shlex
        import verify
        workflow = (check_boundaries.ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        commands = [tuple(shlex.split(line.split("run:", 1)[1])) for line in workflow.splitlines()
                    if "run: cargo test" in line and "gpu_rich_editor_parity" in line]
        self.assertEqual(len(commands), 1)
        self.assertEqual([cmd for cmd in verify.GPU_CHECKS if "fret-rich-editor" in cmd], commands)

    def test_wasm_runner_honors_host_override_without_node(self):
        import verify
        with patch.object(verify.shutil, "which", return_value=None):
            with self.assertRaisesRegex(RuntimeError, "Node.js"):
                verify.wasm_runner({})
            self.assertEqual(verify.wasm_runner({verify.WASM_RUNNER: "custom-runner"}), "custom-runner")
        with patch.object(verify.shutil, "which", return_value="node"):
            self.assertEqual(verify.wasm_runner({}), "node tests/wasm.cjs")

    def test_verify_wasm_kits_matches_ci_workflow(self):
        import verify as verify_tool
        verify_tool.check_wasm_kits()

        for group, checks in (("local_checks", verify_tool.WASM_CHECKS), ("lint_checks", verify_tool.LINT_CHECKS)):
            filtered = tuple(c for c in checks if not (c[1] in {"test", "clippy"} and "html" in c
                                                       and verify_tool.WASM[1] in c))
            with self.assertRaises(RuntimeError):
                verify_tool.check_wasm_kits(**{group: filtered})

        # Dropping the default-features fret-editor-ai package from the kit matrix must fail.
        without_default_ai = tuple(
            tuple(
                tok
                for idx, tok in enumerate(cmd)
                if not (
                    "--features" not in cmd
                    and "--no-default-features" not in cmd
                    and (
                        (tok == "-p" and idx + 1 < len(cmd) and cmd[idx + 1] == "fret-editor-ai")
                        or (tok == "fret-editor-ai" and idx > 0 and cmd[idx - 1] == "-p")
                    )
                )
            )
            for cmd in verify_tool.WASM_CHECKS
        )
        with self.assertRaises(RuntimeError):
            verify_tool.check_wasm_kits(without_default_ai)

        # Dropping the headless --no-default-features fret-editor-ai check must fail.
        without_headless_ai = tuple(
            cmd
            for cmd in verify_tool.WASM_CHECKS
            if not ("fret-editor-ai" in cmd and "--no-default-features" in cmd)
        )
        self.assertLess(len(without_headless_ai), len(verify_tool.WASM_CHECKS))
        with self.assertRaises(RuntimeError):
            verify_tool.check_wasm_kits(without_headless_ai)

        # Dropping or mutating the editor-view feature fret-editor-ai check must fail.
        without_view_ai = tuple(
            cmd
            for cmd in verify_tool.WASM_CHECKS
            if not ("fret-editor-ai" in cmd and "editor-view" in cmd)
        )
        self.assertLess(len(without_view_ai), len(verify_tool.WASM_CHECKS))
        with self.assertRaises(RuntimeError):
            verify_tool.check_wasm_kits(without_view_ai)

        mutated_view_ai = tuple(
            tuple("other-feature" if tok == "editor-view" else tok for tok in cmd)
            if ("fret-editor-ai" in cmd and "editor-view" in cmd)
            else cmd
            for cmd in verify_tool.WASM_CHECKS
        )
        with self.assertRaises(RuntimeError):
            verify_tool.check_wasm_kits(mutated_view_ai)

        # Dropping the root fret feature-matrix check must fail.
        without_root_fret = tuple(
            cmd
            for cmd in verify_tool.WASM_CHECKS
            if not ("-p" in cmd and "fret" in cmd and "--no-default-features" in cmd)
        )
        self.assertLess(len(without_root_fret), len(verify_tool.WASM_CHECKS))
        with self.assertRaises(RuntimeError):
            verify_tool.check_wasm_kits(without_root_fret)

        # Unsupported target-selection flags must be rejected both BEFORE and AFTER --target.
        for bad_flag in ("--bins", "--tests", "--lib"):
            before_target = tuple(
                (*cmd[:3], bad_flag, *cmd[3:])
                if ("fret-editor-ai" in cmd and "--no-default-features" in cmd)
                else cmd
                for cmd in verify_tool.WASM_CHECKS
            )
            after_target = tuple(
                (*cmd, bad_flag)
                if ("fret-editor-ai" in cmd and "--no-default-features" in cmd)
                else cmd
                for cmd in verify_tool.WASM_CHECKS
            )
            with self.assertRaises(RuntimeError):
                verify_tool.check_wasm_kits(before_target)
            with self.assertRaises(RuntimeError):
                verify_tool.check_wasm_kits(after_target)


class PublishableDocsAndPlatformApiTests(unittest.TestCase):
    def test_all_44_publishable_libraries_enforce_missing_docs_with_zero_exemptions(self):
        errors = []
        checked = check_boundaries.check_publishable_missing_docs(
            check_boundaries.CargoQueries(),
            check_boundaries.SourceFiles(),
            errors,
        )
        self.assertEqual(errors, [])
        self.assertGreaterEqual(checked, 44)

    def test_missing_docs_root_lint_and_production_suppression_detection(self):
        self.assertTrue(check_boundaries.has_crate_missing_docs_lint("#![warn(missing_docs)]\npub struct A;"))
        self.assertTrue(check_boundaries.has_crate_missing_docs_lint("//! Docs.\n#![deny(clippy::all, missing_docs)]\n"))
        self.assertFalse(check_boundaries.has_crate_missing_docs_lint("#![warn(rustfmt::missing_docs)]\npub struct A;"))
        self.assertFalse(check_boundaries.has_crate_missing_docs_lint("#![warn(clippy::missing_docs)]\npub struct A;"))
        self.assertFalse(check_boundaries.has_crate_missing_docs_lint("#![cfg_attr(feature = \"docs\", warn(missing_docs))]\n"))
        self.assertFalse(check_boundaries.has_crate_missing_docs_lint("pub struct Undocumented;"))

        source = """\
#![warn(missing_docs)]
#![allow(missing_docs)]
#[allow(clippy::too_many_arguments, missing_docs)]
pub fn a() {}
#[expect(rustdoc::missing_docs, reason = "nope")]
pub fn b() {}
#[cfg_attr(feature = "extra", allow(warnings))]
pub fn c() {}
pub struct S {
    #[cfg(test)]
    pub test_field: u32
}
#[allow(missing_docs)]
pub fn after_unterminated_test_field() {}
impl S {
    #![allow(missing_docs)]
    pub fn undocumented(&self) {}
}
#[cfg(test)]
#[allow(missing_docs)]
mod tests {
    #![allow(missing_docs, warnings)]
    pub fn helper() {}
}
#[cfg(test)]
#[expect(warnings)]
fn test_helper() {}
"""
        hits = check_boundaries.missing_docs_suppression_lines(source)
        self.assertEqual(
            hits,
            [
                (2, "#![allow(missing_docs)]"),
                (3, "#[allow(missing_docs)]"),
                (5, "#[expect(rustdoc::missing_docs)]"),
                (7, "#[allow(warnings)]"),
                (13, "#[allow(missing_docs)]"),
                (16, "#![allow(missing_docs)]"),
            ],
        )

    def test_platform_public_os_type_leaks_through_cargo_rename(self):
        crate = check_boundaries.ROOT / "platform/fret-platform-macos"
        packages = [{
            "manifest_path": str(crate / "Cargo.toml"),
            "dependencies": [{"name": "objc2-io-surface", "rename": "native-surface"}],
        }]
        source = "pub fn raw() -> native_surface::IOSurfaceRef { todo!() }"
        errors = []
        check_boundaries.check_platform_public_os_types({
            crate / "src/iosurface.rs": source,
            crate.parent / "fret-platform-linux/src/lib.rs": source,
        }, errors, packages)
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("fret-platform-macos/src/iosurface.rs:1:", errors[0])
        self.assertIn("keep raw OS dependency native_surface out", errors[0])

    def test_macos_presentation_dependencies_must_stay_private(self):
        path = check_boundaries.ROOT / "platform/fret-platform-macos/src/iosurface.rs"
        for package, native in (
            ("objc2_core_foundation", "CFString"), ("objc2_core_graphics", "CGColorSpace"),
            ("objc2_io_surface", "IOSurfaceRef"), ("objc2_quartz_core", "CALayer"),
        ):
            with self.subTest(package=package):
                errors = []
                source = f"use {package}::{native} as Native;\npub fn raw() -> Native {{ todo!() }}"
                check_boundaries.check_platform_public_os_types({path: source}, errors)
                self.assertEqual(len(errors), 1, errors)
                self.assertIn(f"keep raw OS dependency {package} out", errors[0])

    def test_platform_public_os_type_leak_ratchet_passes_repo_and_catches_leaks(self):
        files = check_boundaries.SourceFiles()
        errors = []
        platform_sources = {}
        for directory in sorted((check_boundaries.ROOT / "platform").glob("*/src")):
            platform_sources.update(files.rust_sources(directory))
        check_boundaries.check_platform_public_os_types(platform_sources, errors)
        self.assertEqual(errors, [])

        path = check_boundaries.ROOT / "platform/fret-platform-linux/src/x11.rs"
        source = """\
extern crate winsafe as win_alias;
use x11rb::protocol::xproto::Window;
use zbus::Connection;
#[cfg(test)]
use objc2::*;
pub struct LocalSafe;
pub fn safe_fn() -> LocalSafe { LocalSafe }
pub struct PrivateWrapper(Window);
pub fn leaked_window() -> Window { todo!() }
pub use zbus::Error;
pub struct BadStruct {
    pub conn: Connection,
    #[cfg(test)]
    pub test_only_win: Window,
}
impl BadStruct {
    pub fn inherent_leak(&self) -> Connection { todo!() }
    pub fn alias_leak(&self) -> win_alias::HWND { todo!() }
}
impl From<win_alias::HWND> for BadStruct {
    fn from(_: win_alias::HWND) -> Self { todo!() }
}
pub unsafe trait BadTrait {
    fn leak(&self) -> Connection;
}
#[cfg(test)]
const LESS: bool = 1 < 2;
pub fn after_test_const() -> Connection { todo!() }
#[cfg(test)]
mod tests {
    use x11rb::protocol::xproto::Window;
    pub fn test_only() -> Window { todo!() }
}
"""
        leak_errors = []
        check_boundaries.check_platform_public_os_types({path: source}, leak_errors)
        self.assertEqual(
            leak_errors,
            [
                "platform/fret-platform-linux/src/x11.rs:9: keep raw OS dependency x11rb out of public platform API declarations",
                "platform/fret-platform-linux/src/x11.rs:10: keep raw OS dependency zbus out of public platform API declarations",
                "platform/fret-platform-linux/src/x11.rs:12: keep raw OS dependency zbus out of public platform API declarations",
                "platform/fret-platform-linux/src/x11.rs:17: keep raw OS dependency zbus out of public platform API declarations",
                "platform/fret-platform-linux/src/x11.rs:18: keep raw OS dependency winsafe out of public platform API declarations",
                "platform/fret-platform-linux/src/x11.rs:20: keep raw OS dependency winsafe out of public platform API declarations",
                "platform/fret-platform-linux/src/x11.rs:23: keep raw OS dependency zbus out of public platform API declarations",
                "platform/fret-platform-linux/src/x11.rs:28: keep raw OS dependency zbus out of public platform API declarations",
            ],
        )


if __name__ == "__main__":
    unittest.main()
