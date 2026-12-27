#!/usr/bin/env python3
"""Unit and integration tests for `tools/migrate_adr0029.py`."""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parent
REPO_ROOT = TOOLS_DIR.parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import migrate_adr0029 as mod


class TestWireTableSSOT(unittest.TestCase):
    def test_parses_all_50_controllers_and_226_roles_from_wire_table_rs(self) -> None:
        table = mod.load_wire_table()
        self.assertEqual(len(table.by_name), 50)
        self.assertEqual(len(table.by_tag), 50)
        total_roles = sum(len(c.roles_by_key) for c in table.by_name.values())
        self.assertEqual(total_roles, 226)

        self.assertIn("Button", table.by_name)
        self.assertEqual(table.by_name["Button"].tag, "base_button")
        self.assertEqual(table.by_name["Button"].roles_by_key["trigger"].nominal, "Trigger")

        self.assertIn("Tabs", table.by_name)
        self.assertEqual(table.by_name["Tabs"].roles_by_key["dirty_indicator"].nominal, "DirtyIndicator")

        self.assertIn("Dialog", table.by_name)
        self.assertEqual(table.by_name["Dialog"].roles_by_key["overlay_title"].nominal, "OverlayTitle")

        self.assertIn("MenuItem", table.by_name)
        self.assertEqual(len(table.by_name["MenuItem"].roles_by_key), 0)

        self.assertIn("orientation", table.enum_props)
        self.assertIn("horizontal", table.enum_props["orientation"])
        self.assertIn("vertical", table.enum_props["orientation"])
        self.assertIn("activation", table.enum_props)
        self.assertIn("presentation", table.enum_props)


class TestMigrationRules(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.table = mod.load_wire_table()

    def assertIdempotent(self, migrated: str, *, clean_defaults: bool = False) -> None:
        second = mod.migrate_source(migrated, self.table, clean_defaults=clean_defaults)
        self.assertEqual(
            second.migrated,
            migrated,
            f"Migration was not idempotent:\n--- 1st ---\n{migrated}\n--- 2nd ---\n{second.migrated}",
        )
        self.assertFalse(second.changed)

    def test_as_part_to_wire_and_export_part_preservation(self) -> None:
        src = (
            "@fret(1)\n"
            "export component MyDialog() wraps headless::Dialog {\n"
            "    col as export part root: Skin<Paint> {\n"
            "        row() as part trigger\n"
            "        col() as export part content: Skin<Paint, Typography> {\n"
            "            button() @wire(headless::Dialog::Close) as export part close: Skin<Paint>\n"
            "            text(\"Title\") as export part overlay_title: Skin<Typography>\n"
            "            row() as part custom_visual\n"
            "        }\n"
            "    }\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        expected = (
            "@fret(1)\n"
            "export component MyDialog() wraps headless::Dialog {\n"
            "    col as export part root: Skin<Paint> {\n"
            "        row() @wire(headless::Dialog::Trigger)\n"
            "        col() @wire(headless::Dialog::Content) as export part content: Skin<Paint, Typography> {\n"
            "            button() @wire(headless::Dialog::Close) as export part close: Skin<Paint>\n"
            "            text(\"Title\") @wire(headless::Dialog::OverlayTitle) as export part overlay_title: Skin<Typography>\n"
            "            row() as part custom_visual\n"
            "        }\n"
            "    }\n"
            "}\n"
        )
        self.assertEqual(res.migrated, expected)
        self.assertEqual(res.counts["as-part-to-wire"], 1)
        self.assertEqual(res.counts["export-part-attach-wire"], 2)
        self.assertTrue(any(m.category == "unknown-controller-part" for m in res.manual_items))
        self.assertIdempotent(res.migrated)

    def test_as_part_relay_reported_without_corrupting_syntax(self) -> None:
        src = (
            "@fret(1)\n"
            "component TagInput() wraps headless::Field {\n"
            "    col {\n"
            "        InnerInput() as part input = host {\n"
            "            slot\n"
            "        }\n"
            "    }\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        self.assertEqual(res.migrated, src)
        self.assertFalse(res.changed)
        self.assertEqual(len(res.manual_items), 1)
        self.assertEqual(res.manual_items[0].category, "wire-part-relay")
        self.assertIdempotent(res.migrated)

    def test_export_part_relay_attaches_wire_and_preserves_relay(self) -> None:
        src = (
            "@fret(1)\n"
            "component MySelect() wraps headless::Select {\n"
            "    col {\n"
            "        SelectOption() as export part option = option\n"
            "        InnerBtn() as export part trigger = btn\n"
            "    }\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        self.assertIn("@wire(headless::Select::Option) as export part option = option", res.migrated)
        self.assertIn("@wire(headless::Select::Trigger) as export part trigger = btn", res.migrated)
        self.assertTrue(any(m.category == "export-part-relay-verify" for m in res.manual_items))
        self.assertIdempotent(res.migrated)

    def test_inout_relay_vs_local_state_migration(self) -> None:
        src = (
            "@fret(1)\n"
            "component Wrapper(\n"
            "    inout selected: RowKey? = null,\n"
            "    inout mutated: Int? = null,\n"
            "    inout intent_mutated: String? = null,\n"
            "    inout open: Bool = false,\n"
            "    inout already_state: Int = state(42),\n"
            "    inout? already_relay: Bool?,\n"
            "    inout! req: String,\n"
            "    inout controlled: Bool,\n"
            "    inout: Bool = false,\n"
            ") {\n"
            "    col(selected <=>? selected, open <=>? open) {\n"
            "        on click => {\n"
            "            set mutated = 1\n"
            "            emit write_intent(intent_mutated, \"ok\")\n"
            "        }\n"
            "    }\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        self.assertIn("    inout? selected: RowKey?,\n", res.migrated)
        self.assertIn("    inout mutated: Int? = state(null),\n", res.migrated)
        self.assertIn("    inout intent_mutated: String? = state(null),\n", res.migrated)
        self.assertIn("    inout open: Bool = state(false),\n", res.migrated)
        self.assertIn("    inout already_state: Int = state(42),\n", res.migrated)
        self.assertIn("    inout? already_relay: Bool?,\n", res.migrated)
        self.assertIn("    inout! req: String,\n", res.migrated)
        self.assertIn("    inout controlled: Bool,\n", res.migrated)
        self.assertIn("    inout: Bool = false,\n", res.migrated)
        self.assertEqual(res.counts["inout-relay"], 1)
        self.assertEqual(res.counts["inout-state"], 3)
        self.assertIdempotent(res.migrated)

    def test_string_headless_enum_props_and_label_safety(self) -> None:
        src = (
            "@fret(1)\n"
            "export component TabsHost(activation: Mode = .Auto, lifecycle: LC = .Keep) wraps headless::Tabs {\n"
            "    event close()\n"
            "    flow(\n"
            "        orientation: \"horizontal\",\n"
            "        activation: activation == .Manual ? \"manual\" : \"automatic\",\n"
            "        keep_lifecycle: match lifecycle {\n"
            "            .Keep => \"keep\",\n"
            "            .Release => \"release\",\n"
            "            .Destroy => \"destroy\",\n"
            "        },\n"
            "        a11y_label: \"horizontal\",\n"
            "    ) {\n"
            "        text(\"vertical\")\n"
            "        command_palette(presentation: \"embedded\")\n"
            "    }\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        self.assertIn("orientation: .horizontal,", res.migrated)
        self.assertIn("activation: activation == .Manual ? .manual : .automatic,", res.migrated)
        self.assertIn(".Keep => .keep,", res.migrated)
        self.assertIn(".Release => .release,", res.migrated)
        self.assertIn(".Destroy => .destroy,", res.migrated)
        self.assertIn("command_palette(presentation: .embedded)", res.migrated)
        # User text and non-enum strings must never be altered.
        self.assertIn('a11y_label: "horizontal",', res.migrated)
        self.assertIn('text("vertical")', res.migrated)
        self.assertEqual(res.counts["string-enum-to-dot"], 7)
        self.assertIdempotent(res.migrated)

    def test_clean_defaults_strips_only_redundant_text_and_icon_defaults(self) -> None:
        src = (
            "@fret(1)\n"
            "export component Card(...root: Props<A11y>) {\n"
            "    col {\n"
            "        text(\"Hello\", selectable: false)\n"
            "        text(\"Copyable\", selectable: true)\n"
            "        rich_text(\n"
            "            \"Rich\",\n"
            "            selectable: false,\n"
            "            color: #fff,\n"
            "        )\n"
            "        icon($Icons.close, size: 14dp, a11y: .decorative, hit: .none)\n"
            "        icon($Icons.info, a11y: .decorative, a11y_label: \"Info\")\n"
            "        icon($Icons.star, a11y: .decorative, ...root)\n"
            "        frame(a11y: .decorative)\n"
            "    }\n"
            "}\n"
        )
        # Without --clean-defaults: untouched.
        res_off = mod.migrate_source(src, self.table, clean_defaults=False)
        self.assertFalse(res_off.changed)

        # With --clean-defaults: only redundant defaults stripped.
        res_on = mod.migrate_source(src, self.table, clean_defaults=True)
        self.assertIn('text("Hello")', res_on.migrated)
        self.assertIn('text("Copyable", selectable: true)', res_on.migrated)
        self.assertNotIn("selectable: false", res_on.migrated)
        self.assertIn("icon($Icons.close, size: 14dp, hit: .none)", res_on.migrated)
        self.assertIn('icon($Icons.info, a11y: .decorative, a11y_label: "Info")', res_on.migrated)
        self.assertIn("icon($Icons.star, a11y: .decorative, ...root)", res_on.migrated)
        self.assertIn("frame(a11y: .decorative)", res_on.migrated)
        self.assertEqual(res_on.counts["clean-default-selectable"], 2)
        self.assertEqual(res_on.counts["clean-default-icon-a11y"], 1)
        self.assertIdempotent(res_on.migrated, clean_defaults=True)

    def test_preserves_comments_strings_raw_strings_format_strings_and_crlf(self) -> None:
        src = (
            "@fret(1)\r\n"
            "// as part trigger inout x: Bool? = null orientation: \"vertical\"\r\n"
            "/* outer /* nested as part content */ inout y: Int = 0 */\r\n"
            "export component Safe(\r\n"
            "    inout x: Bool? = null,\r\n"
            ") wraps headless::Button {\r\n"
            "    col {\r\n"
            "        text(\"as part trigger orientation: \\\"vertical\\\"\")\r\n"
            "        text(r#\"as part trigger inout z: Int? = null\"#)\r\n"
            "        text(f\"{x} as part trigger {r#\"inner }\"#}\")\r\n"
            "        button() as part trigger\r\n"
            "    }\r\n"
            "}\r\n"
        )
        res = mod.migrate_source(src, self.table)
        self.assertIn("// as part trigger inout x: Bool? = null orientation: \"vertical\"\r\n", res.migrated)
        self.assertIn("/* outer /* nested as part content */ inout y: Int = 0 */\r\n", res.migrated)
        self.assertIn('text("as part trigger orientation: \\"vertical\\"")\r\n', res.migrated)
        self.assertIn('text(r#"as part trigger inout z: Int? = null"#)\r\n', res.migrated)
        self.assertIn('text(f"{x} as part trigger {r#"inner }"#}")\r\n', res.migrated)
        self.assertIn("    inout? x: Bool?,\r\n", res.migrated)
        self.assertIn("        button() @wire(headless::Button::Trigger)\r\n", res.migrated)
        # CRLF preserved throughout.
        self.assertEqual(res.migrated.count("\r\n"), src.count("\r\n"))
        self.assertIdempotent(res.migrated)


class TestCLIIntegration(unittest.TestCase):
    def test_cli_check_diff_write_and_idempotent_second_check(self) -> None:
        sample = (
            "@fret(1)\n"
            "export component Sample(inout open: Bool? = null) wraps headless::Dialog {\n"
            "    col(open <=>? open) {\n"
            "        button() as part trigger\n"
            "        text(\"Hi\", selectable: false)\n"
            "    }\n"
            "}\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            fret_file = Path(tmp) / "sample.fret"
            fret_file.write_text(sample, encoding="utf-8")

            # 1. --check --diff does not modify file and exits 1.
            p_check = subprocess.run(
                [sys.executable, str(TOOLS_DIR / "migrate_adr0029.py"), "--check", "--diff", "--clean-defaults", str(fret_file)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(p_check.returncode, 1, p_check.stdout + p_check.stderr)
            self.assertIn("-export component Sample(inout open: Bool? = null)", p_check.stdout)
            self.assertIn("+export component Sample(inout? open: Bool?)", p_check.stdout)
            self.assertEqual(fret_file.read_text(encoding="utf-8"), sample)

            # 2. --write applies edits and exits 0.
            p_write = subprocess.run(
                [sys.executable, str(TOOLS_DIR / "migrate_adr0029.py"), "--write", "--clean-defaults", str(fret_file)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(p_write.returncode, 0, p_write.stdout + p_write.stderr)
            written = fret_file.read_text(encoding="utf-8")
            self.assertIn("inout? open: Bool?", written)
            self.assertIn("@wire(headless::Dialog::Trigger)", written)
            self.assertIn('text("Hi")', written)

            # 3. Second --check exits 0 (strictly idempotent).
            p_second = subprocess.run(
                [sys.executable, str(TOOLS_DIR / "migrate_adr0029.py"), "--check", "--clean-defaults", str(fret_file)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(p_second.returncode, 0, p_second.stdout + p_second.stderr)
            self.assertIn("Files with changes: 0", p_second.stdout)

    def test_dry_run_idempotency_across_fret_ui_app_without_modifying_files(self) -> None:
        app_dir = REPO_ROOT / "registries" / "fret-ui-app" / "src"
        if not app_dir.is_dir():
            self.skipTest("registries/fret-ui-app/src not present")
        table = mod.load_wire_table()
        files = mod.iter_fret_files([app_dir])
        self.assertGreater(len(files), 50)
        for path in files:
            src = path.read_text(encoding="utf-8")
            for clean in (False, True):
                first = mod.migrate_source(src, table, clean_defaults=clean)
                second = mod.migrate_source(first.migrated, table, clean_defaults=clean)
                self.assertEqual(
                    second.migrated,
                    first.migrated,
                    f"Non-idempotent migration on {path} (clean_defaults={clean})",
                )


if __name__ == "__main__":
    unittest.main()
