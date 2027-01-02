"""Regression tests for CI change detection."""

from contextlib import redirect_stdout
import io
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tools.check_ci_changes import changed_paths, code_changed, main


class ChangeDetectionTests(unittest.TestCase):
    def test_docs_only_and_large_change_lists(self):
        docs = [f"docs/guides/guide-{index}.md" for index in range(20_000)]
        self.assertFalse(code_changed([*docs, "site/index.html", "README.md", "CHANGELOG.md", "LICENSE-MIT"]))
        source = "crates/fret-core/src/lib.rs"
        self.assertTrue(code_changed([source, *docs]))
        self.assertTrue(code_changed([*docs, source]))

    def test_site_build_inputs_trigger_checks(self):
        for path in (
            "site/wasm-demos/src/lib.rs", "site/demos/demo.fret", "site/demos/gamepad.mjs",
            "site/demos/nested/input.js", "site/assets/player.js", "site/components/catalog.js",
            "site/components/components.js", "site/components/previews/button.fret",
            "site/build_site.py", "site/verify_site.py",
        ):
            with self.subTest(path=path):
                self.assertTrue(code_changed(["docs/intro.md", path]))
        self.assertFalse(code_changed(["site/demos/preview.png"]))

    def test_native_matrix_inputs_trigger_checks(self):
        for path in (
            ".github/workflows/ci.yml", ".github/workflows/update-caches.yml",
            ".github/actions/restore-cargo-cache/action.yml", ".config/nextest-standalone.toml",
            "kits/.config/nextest.toml", "kits/fret-timeline/tests/offscreen/Cargo.toml",
            "fuzz/tests/corpus.rs", "bridges/fret-bevy/Cargo.toml", "ffi/fret-ffi/include/fret.h",
            "examples/settings-starter/Cargo.toml", "examples/egui-coexistence/Cargo.toml",
        ):
            with self.subTest(path=path):
                self.assertTrue(code_changed(["docs/intro.md", path]))

    def test_cross_directory_rename_keeps_both_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def git(*args):
                return subprocess.check_output(["git", *args], cwd=root).decode().strip()

            git("init", "--quiet")
            git("config", "diff.renames", "true")
            (root / "src").mkdir()
            (root / "docs").mkdir()
            (root / "src/source.rs").write_text("pub struct Example;\n", encoding="utf-8")
            git("add", "src/source.rs")
            before = git("write-tree")
            git("mv", "src/source.rs", "docs/example.md")
            after = git("write-tree")

            self.assertEqual(set(changed_paths(before, after, cwd=root)), {"src/source.rs", "docs/example.md"})
            self.assertTrue(code_changed(changed_paths(before, after, cwd=root)))

    def test_empty_diff_and_failed_diff_require_checks(self):
        self.assertTrue(code_changed([]))
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            with patch.dict(os.environ, {"PR_BASE_SHA": "base", "GITHUB_OUTPUT": str(output)}):
                with patch("tools.check_ci_changes.changed_paths", side_effect=subprocess.CalledProcessError(1, "git")):
                    with redirect_stdout(io.StringIO()):
                        main()
            self.assertEqual(output.read_text(encoding="utf-8"), "code_changed=true\n")
