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

from tools.check_package import check_archive, check_workspace, main, publish_layers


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

    def test_declared_readme_keeps_its_path_inside_the_crate(self):
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            readme = crate / "docs/usage.md"
            readme.parent.mkdir()
            readme.write_bytes(b"Usage")
            package = {
                "name": "test-kit",
                "version": "0.1.0",
                "manifest_path": crate / "Cargo.toml",
                "readme": "docs/usage.md",
                "targets": [{"kind": ["lib"], "src_path": crate / "src/lib.rs"}],
            }
            (crate / f"{self.ROOT}.crate").write_bytes(self.archive(extra={"docs/usage.md": b"Usage"}))
            with redirect_stdout(io.StringIO()):
                self.assertEqual(check_workspace(crate, [package]), [])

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
                b'#[cfg(all(test, feature = "source", not(target_arch = "wasm32")))]\nmod tests;\n'
                b"#[cfg(test)]\nmod paint_tests;\n"
            ),
            "src/runtime/vm/tests.rs": b"",
            "src/runtime/vm/paint_tests.rs": b"",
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


class PublishWorkspaceTests(unittest.TestCase):
    def package(self, name, *, publish=None, dependencies=()):
        return {
            "id": name,
            "name": name,
            "version": "0.1.0",
            "publish": publish,
            "dependencies": [{"name": dep, "kind": kind} for dep, kind in dependencies],
        }

    def test_missing_publishable_archives_fail_in_both_workspaces(self):
        root = self.package("fret-core")
        kits = [self.package("fret-grid"), self.package("new-kit", publish=["crates-io"])]
        private = self.package("private-kit", publish=[])
        external = self.package("external")
        metadata = {
            "Cargo.toml": {"packages": [root, external], "workspace_members": [root["id"]]},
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
        self.assertEqual(stderr.getvalue().count("missing publishable archive"), 3)
        for package in [root, *kits]:
            self.assertIn(f"{package['name']}-0.1.0.crate", stderr.getvalue())
        self.assertNotIn("private-kit", stdout.getvalue() + stderr.getvalue())
        self.assertNotIn("external", stdout.getvalue() + stderr.getvalue())

    def test_publish_layers_follow_cross_workspace_normal_and_build_dependencies(self):
        packages = [
            self.package("host", dependencies=[("dockspace", "build")]),
            self.package("dockspace", dependencies=[("core", None), ("external", None)]),
            self.package("core", dependencies=[("host", "dev")]),
            self.package("compiler"),
            self.package("cli", dependencies=[("host", None)]),
        ]
        expected = [["compiler@0.1.0", "core@0.1.0"], ["dockspace@0.1.0"], ["host@0.1.0"], ["cli@0.1.0"]]
        self.assertEqual(publish_layers(packages), expected)
        self.assertEqual(publish_layers(list(reversed(packages))), expected)

    def test_publish_cycles_are_rejected(self):
        packages = [self.package("core", dependencies=[("kit", "build")]),
                    self.package("kit", dependencies=[("core", None)])]
        with self.assertRaisesRegex(ValueError, r"publish dependency cycle: (core -> kit -> core|kit -> core -> kit)"):
            publish_layers(packages)
        with self.assertRaisesRegex(ValueError, "publish dependency cycle: core -> core"):
            publish_layers([self.package("core", dependencies=[("core", None)])])
