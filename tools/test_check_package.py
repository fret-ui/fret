"""Regression checks for crate contents, workspace coverage, and publish order."""

from contextlib import redirect_stderr, redirect_stdout
import gzip
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from tools.build_archives import patches
from tools.check_package import CRATES_IO_SOURCE, check_archive, check_workspace, main, publish_layers, version_matches


class PackageArchiveTests(unittest.TestCase):
    ROOT = "test-kit-0.1.0"
    ENTRIES = {"Cargo.toml", "src/lib.rs", "build.rs"}

    def archive(self, missing=None, extra=None):
        output = io.BytesIO()
        files = {name: name.encode("utf-8") for name in self.ENTRIES}
        files.update(extra or {})
        files.pop(missing, None)
        with tarfile.open(fileobj=output, mode="w") as archive:
            for name, data in sorted(files.items()):
                member = tarfile.TarInfo(f"{self.ROOT}/{name}")
                member.size = len(data)
                archive.addfile(member, io.BytesIO(data))
        return gzip.compress(output.getvalue())

    def verify(self, content, **options):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / f"{self.ROOT}.crate"
            path.write_bytes(content)
            check_archive(path, {}, **options)

    def test_archive_patches_follow_normalized_direct_dependencies(self):
        deps = [
            {"kind": None, "name": "core", "path": "core", "req": "^1"},
            {"kind": "dev", "name": "core", "path": "core", "req": "^1"},
            {"kind": "dev", "name": "editor", "path": "editor", "req": "^1"},
            {"kind": "dev", "name": "fixture", "path": "fixture", "req": "*"},
            {"kind": None, "name": "external", "req": "*"},
        ]
        self.assertEqual(patches({"dependencies": deps}), [
            'patch.crates-io.core.path="core"', 'patch.crates-io.editor.path="editor"',
        ])

    def test_archived_test_modules_are_complete(self):
        missing = self.archive(extra={"src/lib.rs": b"mod wheel;"})
        with self.assertRaisesRegex(ValueError, "unresolved Rust module.*wheel"):
            self.verify(missing)
        self.verify(self.archive(extra={"src/lib.rs": b"mod wheel;", "src/wheel.rs": b""}))

    def test_archived_test_module_path_override(self):
        files = {"src/lib.rs": b"#[cfg(test)] mod tests;",
                 "src/tests.rs": b'#[cfg(test)] #[path = "wheel_tests.rs"] mod wheel;'}
        with self.assertRaisesRegex(ValueError, "unresolved Rust module.*wheel_tests"):
            self.verify(self.archive(extra=files))
        self.verify(self.archive(extra={**files, "src/wheel_tests.rs": b""}))

    def test_required_regular_files(self):
        entries = ("src/lib.rs", "build.rs")
        self.verify(self.archive(), entry_files=entries)
        for name in self.ENTRIES:
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, f"missing {name}"):
                self.verify(self.archive(missing=name), entry_files=entries)

    def test_archive_requires_declared_binary_entry(self):
        binary = "src/bin/main.rs"
        with self.assertRaisesRegex(ValueError, f"missing {binary}"):
            self.verify(self.archive(), entry_files=(binary,))
        self.verify(self.archive(missing="src/lib.rs", extra={binary: b""}), entry_files=(binary,))

    def test_derive_archive_and_readme_are_required(self):
        self.ROOT = "fret-derive-0.1.0"
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            archive = crate / f"{self.ROOT}.crate"
            package = {
                "name": "fret-derive",
                "version": "0.1.0",
                "manifest_path": crate / "Cargo.toml",
                "readme": "README.md",
                "targets": [{"kind": ["proc-macro"], "src_path": crate / "src/lib.rs"}],
            }
            (crate / "README.md").write_bytes(b"README.md")
            errors = check_workspace(crate, [package])
            self.assertEqual(len(errors), 1)
            self.assertIn("missing publishable archive", errors[0])
            self.assertIn(archive.name, errors[0])
            archive.write_bytes(self.archive())
            self.assertIn("missing README.md", check_workspace(crate, [package])[0])
            archive.write_bytes(self.archive(extra={"README.md": b"README.md"}))
            with redirect_stdout(io.StringIO()):
                self.assertEqual(check_workspace(crate, [package]), [])

    def test_tree_sitter_archive_requires_upstream_notice(self):
        from tools.check_package import check_package_archive
        self.ROOT = "tree-sitter-fret-0.1.0"
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            archive = crate / f"{self.ROOT}.crate"
            package = {"name": "tree-sitter-fret", "manifest_path": crate / "Cargo.toml",
                       "readme": "README.md", "targets": []}
            files = {"README.md": b"Grammar", "THIRD-PARTY-NOTICES": b"Upstream MIT notice"}
            for name, content in files.items():
                (crate / name).write_bytes(content)
            archive.write_bytes(self.archive(extra=files))
            check_package_archive(archive, package, licensed=False)
            archive.write_bytes(self.archive(missing="THIRD-PARTY-NOTICES", extra=files))
            with self.assertRaisesRegex(ValueError, "missing THIRD-PARTY-NOTICES"):
                check_package_archive(archive, package, licensed=False)

    def test_editor_archive_includes_the_runnable_host_example(self):
        self.ROOT = "fret-editor-0.1.0"
        example = "examples/rich_document.rs"
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            archive = crate / f"{self.ROOT}.crate"
            package = {
                "name": "fret-editor", "version": "0.1.0",
                "manifest_path": crate / "Cargo.toml", "readme": "README.md",
                "targets": [{"kind": ["lib"], "src_path": crate / "src/lib.rs"}],
            }
            (crate / "examples/rich_document").mkdir(parents=True)
            files = {"README.md": b"README", example: b"fn main() {}", "examples/rich_document/host.rs": b""}
            for name, data in files.items():
                (crate / name).write_bytes(data)
            root = Path(__file__).resolve().parents[1]
            licenses = ("LICENSE-APACHE", "LICENSE-MIT")
            files.update((name, (root / name).read_bytes()) for name in licenses)
            for name in licenses:
                with self.subTest(missing=name):
                    archive.write_bytes(self.archive(missing=name, extra=files))
                    self.assertIn(f"missing {name}", check_workspace(crate, [package])[0])
            archive.write_bytes(self.archive(missing=example, extra=files))
            self.assertIn(f"missing {example}", check_workspace(crate, [package])[0])
            archive.write_bytes(self.archive(extra=files))
            with redirect_stdout(io.StringIO()):
                self.assertEqual(check_workspace(crate, [package]), [])

    def test_readme_must_point_to_the_local_readme_even_without_license_checks(self):
        self.ROOT = "fret-cli-0.1.0"
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            (crate / "README.md").write_bytes(b"README.md")
            (crate / "docs").mkdir()
            (crate / "docs/usage.md").write_bytes(b"Usage")
            package = {
                "name": "fret-cli",
                "version": "0.1.0",
                "manifest_path": crate / "Cargo.toml",
                "targets": [{"kind": ["lib"], "src_path": crate / "src/lib.rs"}],
            }
            archive = crate / f"{self.ROOT}.crate"
            archive.write_bytes(self.archive(extra={"README.md": b"README.md", "docs/usage.md": b"Usage"}))
            for readme in (None, "docs/usage.md", "../README.md"):
                with self.subTest(readme=readme):
                    package["readme"] = readme
                    self.assertIn("readme must point to the crate's README.md", check_workspace(crate, [package])[0])

            package["readme"] = "README.md"
            archive.write_bytes(self.archive(extra={"README.md": b"Stale contents"}))
            self.assertIn("README.md does not match the source bytes", check_workspace(crate, [package])[0])

    def test_gzip_truncation_crc_and_isize(self):
        content = self.archive()
        for index, message in [(-8, "CRC check failed"), (-4, "Incorrect length")]:
            damaged = bytearray(content)
            damaged[index] ^= 1
            with self.subTest(index=index), self.assertRaisesRegex(ValueError, message):
                self.verify(damaged)
        with self.assertRaisesRegex(ValueError, rf"{self.ROOT}\.crate: invalid archive:"):
            self.verify(content[:-8])
        with self.assertRaisesRegex(ValueError, rf"{self.ROOT}\.crate: invalid archive:"):
            self.verify(content[:len(content) // 2])

    def test_src_unit_modules_declared_under_cfg_test_are_allowed(self):
        self.verify(self.archive(extra={
            "src/lib.rs": b"mod runtime;\n#[cfg(test)]\nmod tests;\n",
            "src/tests.rs": b"",
            "src/runtime/mod.rs": b"mod vm;\n#[cfg(test)]\npub(crate) mod test_support;\n",
            "src/runtime/test_support.rs": b"",
            "src/runtime/vm.rs": (
                b'#[cfg(all(feature = "source", test, not(target_arch = "wasm32")))]\nmod tests;\n'
                b'#[cfg(test)] #[doc = "Paint tests"] mod paint_tests;\n'
            ),
            "src/runtime/vm/tests.rs": b"",
            "src/runtime/vm/paint_tests.rs": b"",
        }))

    def test_inline_module_resolves_test_files_in_its_own_directory(self):
        source = b"mod ui { #[cfg(all(unix, test))] mod draw_tests; }"
        self.verify(self.archive(extra={"src/lib.rs": source, "src/ui/draw_tests.rs": b""}))
        with self.assertRaisesRegex(ValueError, "test path included: src/draw_tests.rs"):
            self.verify(self.archive(extra={"src/lib.rs": source, "src/draw_tests.rs": b""}))

    def test_bin_entries_and_test_only_parent_modules_are_followed(self):
        self.verify(self.archive(extra={
            "src/main.rs": b"#[cfg(test)] mod unit { mod cli_tests; }",
            "src/unit/cli_tests.rs": b"",
            "src/bin/tool.rs": b"#[cfg(test)] mod tool_tests;",
            "src/bin/tool_tests.rs": b"",
        }), entry_files=("src/main.rs", "src/bin/tool.rs"))

    def test_explicit_paths_are_relative_to_the_declaring_file(self):
        self.verify(self.archive(extra={
            "src/lib.rs": b"mod ui;",
            "src/ui.rs": b'#[path = "paint/entry.rs"] mod paint;',
            "src/paint/entry.rs": b'#[cfg(test)] #[path = r#"draw_tests.rs"#] mod draw;',
            "src/paint/draw_tests.rs": b"",
        }))

    def test_block_comments_strings_and_macros_do_not_declare_modules(self):
        for source in (
            b"/* nested /* comment */ #[cfg(test)] mod draw_tests; */",
            b'const DOC: &str = r###"\n#[cfg(test)] mod draw_tests;\n"###;',
            b"quote!(#[cfg(test)] mod draw_tests;);",
        ):
            with self.subTest(source=source), self.assertRaisesRegex(ValueError, "test path included: src/draw_tests.rs"):
                self.verify(self.archive(extra={"src/lib.rs": source, "src/draw_tests.rs": b""}))

    def test_unreachable_source_cannot_justify_a_test_file(self):
        with self.assertRaisesRegex(ValueError, "test path included: src/gone/dead_tests.rs"):
            self.verify(self.archive(extra={
                "src/lib.rs": b"",
                "src/gone.rs": b"#[cfg(test)] mod dead_tests;",
                "src/gone/dead_tests.rs": b"",
            }))

    def test_file_reachable_from_production_and_tests_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "test path included: src/draw_tests.rs"):
            self.verify(self.archive(extra={
                "src/lib.rs": b'#[cfg(test)] mod draw_tests;\n#[path = "draw_tests.rs"] mod production;',
                "src/draw_tests.rs": b"",
            }))

    def test_test_files_and_directories_outside_src_are_rejected(self):
        for path in ("tests.rs", "examples/draw_tests.rs", "test_support.rs",
                     "tests/integration.rs", "fixtures/a.bin", "goldens/a.png", "src/tests/mod.rs"):
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, "test path included"):
                self.verify(self.archive(extra={path: b""}))

    def test_stray_src_test_files_are_rejected(self):
        files = {
            "src/lib.rs": b'mod draw;\n#[cfg(any(test, feature = "debug"))]\nmod test_support;\nmod tests;\n',
            "src/draw.rs": b"#[cfg(test)]\nmod draw_tests;\n",
        }
        for path in ("src/tests.rs", "src/draw_tests.rs", "src/test_support.rs"):
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, f"test path included: {path}"):
                self.verify(self.archive(extra={**files, path: b""}))

    def test_cfg_test_submodule_directory_under_src_is_verified_by_reachability(self):
        self.verify(self.archive(extra={
            "src/lib.rs": b"mod surface;\n",
            "src/surface.rs": b"#[cfg(test)]\nmod tests;\n",
            "src/surface/tests.rs": b"mod wheel;\n",
            "src/surface/tests/wheel.rs": b"",
        }))
        with self.assertRaisesRegex(ValueError, "test path included: src/surface/tests/stray.rs"):
            self.verify(self.archive(extra={
                "src/lib.rs": b"mod surface;\n",
                "src/surface.rs": b"#[cfg(test)]\nmod tests;\n",
                "src/surface/tests.rs": b"mod wheel;\n",
                "src/surface/tests/wheel.rs": b"",
                "src/surface/tests/stray.rs": b"",
            }))
        with self.assertRaisesRegex(ValueError, "test path included: src/surface/tests/data.bin"):
            self.verify(self.archive(extra={
                "src/lib.rs": b"mod surface;\n",
                "src/surface.rs": b"#[cfg(test)]\nmod tests;\n",
                "src/surface/tests.rs": b"",
                "src/surface/tests/data.bin": b"raw",
            }))

    def test_feature_test_support_modules_are_allowed(self):
        for lib_rs in (
            b'#[cfg(feature = "test-support")]\npub mod test_support;\n',
            b'#[cfg(any(test, feature = "test-support"))]\npub mod test_support;\n',
            b'#[cfg(all(feature = "test-support", not(target_arch = "wasm32")))]\npub mod test_support;\n',
        ):
            with self.subTest(lib_rs=lib_rs):
                self.verify(self.archive(extra={"src/lib.rs": lib_rs, "src/test_support.rs": b""}))


class PublishWorkspaceTests(unittest.TestCase):
    def package(self, name, *, version="0.1.0", workspace="root", publish=None, dependencies=()):
        return {
            "id": f"{workspace}/{name}@{version}",
            "name": name,
            "version": version,
            "publish": publish,
            "source": None,
            "manifest_path": str(Path(workspace) / name / "Cargo.toml"),
            "dependencies": list(dependencies),
        }

    def dependency(self, name, *, kind=None, source=CRATES_IO_SOURCE, path=None, req="^0.1.0", rename=None):
        return {
            "name": name, "kind": kind, "path": path, "source": None if path else source,
            "req": req, "rename": rename,
        }

    def test_missing_publishable_archives_fail_in_both_workspaces(self):
        root = self.package("fret-core")
        kits = [self.package("fret-grid"), self.package("new-kit", publish=["crates-io"])]
        grammar = self.package("tree-sitter-fret")
        private = self.package("private-kit", publish=[])
        external = self.package("external")
        metadata = {
            "Cargo.toml": {"packages": [root, external], "workspace_members": [root["id"]]},
            "editors/tree-sitter-fret/Cargo.toml": {"packages": [grammar], "workspace_members": [grammar["id"]]},
            "kits/Cargo.toml": {
                "packages": [*kits, private],
                "workspace_members": [package["id"] for package in [*kits, private]],
            },
        }
        stdout, stderr = io.StringIO(), io.StringIO()
        with tempfile.TemporaryDirectory() as directory:
            args = ["check_package.py", str(Path(directory) / "root")]
            env = {"CARGO_TARGET_DIR": str(Path(directory) / "kits")}
            with patch("sys.argv", args), patch.dict("os.environ", env):
                with patch("tools.check_package.subprocess.check_output") as cargo:
                    cargo.side_effect = lambda command, **_: json.dumps(metadata[command[-1]])
                    with redirect_stdout(stdout), redirect_stderr(stderr):
                        self.assertEqual(main(), 1)
        self.assertEqual(stderr.getvalue().count("missing publishable archive"), 4)
        for package in [root, *kits, grammar]:
            self.assertIn(f"{package['name']}-0.1.0.crate", stderr.getvalue())
        self.assertNotIn("private-kit", stdout.getvalue() + stderr.getvalue())
        self.assertNotIn("external", stdout.getvalue() + stderr.getvalue())

    def test_publish_layers_follow_cross_workspace_normal_and_build_dependencies(self):
        packages = [
            self.package("host", dependencies=[self.dependency("dockspace", kind="build")]),
            self.package("dockspace", dependencies=[self.dependency("core"), self.dependency("external")]),
            self.package("core", dependencies=[self.dependency("host", kind="dev")]),
            self.package("compiler"),
            self.package("cli", dependencies=[self.dependency("host")]),
        ]
        expected = [["compiler@0.1.0", "core@0.1.0"], ["dockspace@0.1.0"], ["host@0.1.0"], ["cli@0.1.0"]]
        self.assertEqual(publish_layers(packages), expected)
        self.assertEqual(publish_layers(list(reversed(packages))), expected)

    def test_publish_cycles_are_rejected(self):
        packages = [self.package("core", dependencies=[self.dependency("kit", kind="build")]),
                    self.package("kit", dependencies=[self.dependency("core")])]
        with self.assertRaisesRegex(ValueError, r"publish dependency cycle: core@0\.1\.0 -> kit@0\.1\.0 -> core@0\.1\.0"):
            publish_layers(packages)
        with self.assertRaisesRegex(ValueError, r"publish dependency cycle: core@0\.1\.0 -> core@0\.1\.0"):
            publish_layers([self.package("core", dependencies=[self.dependency("core")])])

    def test_renamed_path_dependency_resolves_by_manifest_directory(self):
        old = self.package("codec", workspace="old", version="0.1.9")
        older_path = str(Path("old") / "other" / ".." / "codec")
        new = self.package("codec", version="0.2.0", dependencies=[
            self.dependency("codec", rename="old_codec", path=older_path),
        ])
        self.assertEqual(publish_layers([new, old]), [["codec@0.1.9"], ["codec@0.2.0"]])
        self.assertEqual(publish_layers([new]), [["codec@0.2.0"]])

    def test_registry_dependency_matches_source_and_version(self):
        old = self.package("codec", workspace="old", version="0.1.9")
        new = self.package("codec", version="0.2.0", dependencies=[
            self.dependency("codec", rename="old_codec", source="sparse+https://index.crates.io/", req="^0.1.2"),
        ])
        self.assertEqual(publish_layers([new, old]), [["codec@0.1.9"], ["codec@0.2.0"]])
        self.assertEqual(publish_layers([new]), [["codec@0.2.0"]])
        new["dependencies"][0]["source"] = "registry+https://registry.example.org/index"
        self.assertEqual(publish_layers([new, old]), [["codec@0.1.9", "codec@0.2.0"]])

    def test_cargo_version_requirements(self):
        examples = (
            ("^0.1.0", "0.2.0", False), ("^0.1.0", "0.1.5", True),
            ("^0.0.5", "0.0.6", False), ("^0.0", "0.0.6", True),
            ("1", "1.8.0", True), ("~1.2", "1.3.0", False),
            ("0.1.*", "0.1.8", True), ("=0.1.0", "0.1.0+build", True),
            (">=0.1, <0.3", "0.2.0", True), (">0.1", "0.1.8", False),
            ("*", "0.1.0-beta", False), ("^0.1.0-beta.1", "0.1.0-beta.2", True),
            ("^0.1.0-beta.1", "0.1.1-beta.2", False),
        )
        for req, version, matches in examples:
            with self.subTest(req=req, version=version):
                self.assertEqual(version_matches(version, req), matches)
