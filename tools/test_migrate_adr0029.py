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
        # Per-controller enum prop SSOT from crates/fret-base/src/controls/:
        self.assertIn("cue_haptic", table.by_name["Button"].enum_props)
        self.assertNotIn("orientation", table.by_name["Button"].enum_props)
        self.assertNotIn("presentation", table.by_name["Button"].enum_props)

        self.assertIn("Tabs", table.by_name)
        self.assertEqual(table.by_name["Tabs"].roles_by_key["dirty_indicator"].nominal, "DirtyIndicator")
        self.assertIn("orientation", table.by_name["Tabs"].enum_props)
        self.assertIn("activation", table.by_name["Tabs"].enum_props)
        self.assertIn("keep_lifecycle", table.by_name["Tabs"].enum_props)
        self.assertNotIn("presentation", table.by_name["Tabs"].enum_props)

        self.assertIn("CommandPalette", table.by_name)
        self.assertIn("presentation", table.by_name["CommandPalette"].enum_props)

        self.assertIn("Dialog", table.by_name)
        self.assertEqual(table.by_name["Dialog"].roles_by_key["overlay_title"].nominal, "OverlayTitle")
        self.assertIn("placement", table.by_name["Dialog"].enum_props)

        self.assertIn("Carousel", table.by_name)
        self.assertIn("snap_align", table.by_name["Carousel"].enum_props)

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

    def test_p1_5_wire_node_boundaries_dedup_and_conflict_reporting(self) -> None:
        # Counterexample 1: child `@wire(headless::Dialog::Trigger)` must NOT mask parent `as export part trigger`.
        src_child = (
            "@fret(1)\n"
            "export component NestedDialog() wraps headless::Dialog {\n"
            "    row as export part trigger {\n"
            "        row @wire(headless::Dialog::Trigger)\n"
            "    }\n"
            "}\n"
        )
        res_child = mod.migrate_source(src_child, self.table)
        self.assertIn(
            "    row @wire(headless::Dialog::Trigger) as export part trigger {\n",
            res_child.migrated,
        )
        self.assertIdempotent(res_child.migrated)

        # Standalone body-head `@wire` on THIS node DOES prevent duplicate attachment.
        src_standalone = (
            "@fret(1)\n"
            "export component StandaloneDialog() wraps headless::Dialog {\n"
            "    row as export part trigger {\n"
            "        @wire(headless::Dialog::Trigger)\n"
            "        text(\"Open\")\n"
            "    }\n"
            "}\n"
        )
        res_standalone = mod.migrate_source(src_standalone, self.table)
        self.assertEqual(res_standalone.migrated, src_standalone)
        self.assertFalse(res_standalone.changed)

        # Counterexample 2: multiple `as export part` on one node with existing `@wire` must NOT duplicate `@wire`.
        src_multi = (
            "@fret(1)\n"
            "export component MultiPart() wraps headless::Button {\n"
            "    row @wire(headless::Button::Trigger) as export part face as export part trigger\n"
            "}\n"
        )
        res_multi = mod.migrate_source(src_multi, self.table)
        self.assertEqual(res_multi.migrated, src_multi)
        self.assertEqual(res_multi.migrated.count("@wire("), 1)
        self.assertFalse(res_multi.changed)

        # Counterexample 3: conflicting existing `@wire` must NOT add a second conflicting `@wire`; report manual conflict.
        src_conflict = (
            "@fret(1)\n"
            "export component ConflictDialog() wraps headless::Dialog {\n"
            "    row @wire(headless::Dialog::Close) as export part trigger\n"
            "}\n"
        )
        res_conflict = mod.migrate_source(src_conflict, self.table)
        self.assertEqual(res_conflict.migrated, src_conflict)
        self.assertFalse(res_conflict.changed)
        self.assertTrue(
            any(m.category == "wire-conflict" for m in res_conflict.manual_items),
            res_conflict.manual_items,
        )
        self.assertIdempotent(res_conflict.migrated)

        # Structural parser edge cases: `else if match ... { ... } { ... }`, comma-less match block arms,
        # and `export part foo: Skin<Paint>` followed by `fill ... { ... }`.
        src_blocks = (
            "@fret(1)\n"
            "export component BlockDialog(k: Int) wraps headless::Dialog {\n"
            "    col {\n"
            "        export part header = header: Skin<Paint, Typography>\n"
            "        fill body {\n"
            "            if k == 0 {\n"
            "                row() as part trigger\n"
            "            } else if match k { 1 => true, _ => false } {\n"
            "                col() as part content\n"
            "            }\n"
            "            match k {\n"
            "                1 => {\n"
            "                    button() as part close\n"
            "                }\n"
            "                _ => {\n"
            "                    text(\"Title\") as part overlay_title\n"
            "                }\n"
            "            }\n"
            "        }\n"
            "    }\n"
            "}\n"
        )
        res_blocks = mod.migrate_source(src_blocks, self.table)
        self.assertIn("@wire(headless::Dialog::Trigger)", res_blocks.migrated)
        self.assertIn("@wire(headless::Dialog::Content)", res_blocks.migrated)
        self.assertIn("@wire(headless::Dialog::Close)", res_blocks.migrated)
        self.assertIn("@wire(headless::Dialog::OverlayTitle)", res_blocks.migrated)
        self.assertEqual(res_blocks.counts["as-part-to-wire"], 4)
        self.assertIdempotent(res_blocks.migrated)

    def test_p2_2_internal_as_part_with_deprecated_suffix_is_preserved_for_manual_review(self) -> None:
        src = (
            "@fret(1)\n"
            "export component DepButton() wraps headless::Button {\n"
            "    row() as part trigger @deprecated(\"use @wire directly\")\n"
            "    col() as export part trigger: Skin<Paint> @deprecated(\"renamed\")\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        # Internal `as part trigger @deprecated(...)` must stay untouched and emit manual review item.
        self.assertIn('row() as part trigger @deprecated("use @wire directly")', res.migrated)
        self.assertTrue(any(m.category == "wire-part-deprecated" for m in res.manual_items))
        # Export part keeps `as export part ... @deprecated(...)` intact with `@wire(...)` prepended.
        self.assertIn(
            'col() @wire(headless::Button::Trigger) as export part trigger: Skin<Paint> @deprecated("renamed")',
            res.migrated,
        )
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

    def test_p1_1_comparison_lt_never_eaten_as_generic_angle_bracket(self) -> None:
        # Counterexample 1: `<` comparison inside param default must not swallow subsequent param.
        src_param = (
            "@fret(1)\n"
            "component C(inout a: Bool = 1 < 2, label: String = \"OK\", map: Map<String, Int> = empty::<String, Int>()) {\n"
            "    text(label)\n"
            "}\n"
        )
        res_param = mod.migrate_source(src_param, self.table)
        self.assertEqual(
            res_param.migrated,
            "@fret(1)\n"
            "component C(inout a: Bool = state(1 < 2), label: String = \"OK\", map: Map<String, Int> = empty::<String, Int>()) {\n"
            "    text(label)\n"
            "}\n",
        )
        self.assertIdempotent(res_param.migrated)

        # Counterexample 2: `<` comparison inside prop ternary must not skip subsequent enum prop.
        src_prop = (
            "@fret(1)\n"
            "component TabsComp(x: Int, ...root: Props<Layout, Paint>) {\n"
            "    tabs(...root<Layout - pad, Paint>, orientation: x < 2 ? \"vertical\" : \"horizontal\", activation: \"manual\")\n"
            "}\n"
        )
        res_prop = mod.migrate_source(src_prop, self.table)
        self.assertIn(
            "tabs(...root<Layout - pad, Paint>, orientation: x < 2 ? .vertical : .horizontal, activation: .manual)",
            res_prop.migrated,
        )
        self.assertEqual(res_prop.counts["string-enum-to-dot"], 3)
        self.assertIdempotent(res_prop.migrated)

    def test_p1_2_write_intent_coalesce_fallback_targets_detected_as_mutated(self) -> None:
        src = (
            "@fret(1)\n"
            "component FallbackIntent(\n"
            "    inout a: Bool? = null,\n"
            "    inout b: Bool? = null,\n"
            "    inout idx_param: Int? = null,\n"
            "    inout pure_relay: Bool? = null,\n"
            ") {\n"
            "    col(pure <=>? pure_relay, idx <=>? idx_param) {\n"
            "        on click => {\n"
            "            emit write_intent(a ?? b, true)\n"
            "            emit write_intent(items[k ?? m] ?? mod::ext ?? b, false)\n"
            "        }\n"
            "    }\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        self.assertIn("inout a: Bool? = state(null),", res.migrated)
        self.assertIn("inout b: Bool? = state(null),", res.migrated)
        self.assertIn("inout? idx_param: Int?,", res.migrated)
        self.assertIn("inout? pure_relay: Bool?,", res.migrated)
        self.assertIdempotent(res.migrated)

    def test_p1_3_nullable_inout_with_unguarded_reads_preserves_state_null_to_avoid_e415(self) -> None:
        src = (
            "@fret(1)\n"
            "component GuardMatrix(\n"
            "    inout unguarded_expr: Bool? = null,\n"
            "    inout unguarded_fmt: String? = null,\n"
            "    inout unguarded_slot: RowKey? = null,\n"
            "    inout unguarded_else: String? = null,\n"
            "    inout unguarded_default_ref: Bool? = null,\n"
            "    derived: Bool? = unguarded_default_ref,\n"
            "    inout guarded_if: String? = null,\n"
            "    inout guarded_ternary: String? = null,\n"
            "    inout pure_relay: RowKey? = null,\n"
            ") {\n"
            "    col(value <=>? pure_relay) {\n"
            "        text(unguarded_expr == null ? \"N\" : \"Y\")\n"
            "        text(f\"val={unguarded_fmt}\")\n"
            "        slot panels(active_key: unguarded_slot)\n"
            "        text(is_provided(unguarded_else) ? \"ok\" : f\"{unguarded_else}\")\n"
            "        if is_provided(guarded_if) {\n"
            "            text(f\"{guarded_if}\")\n"
            "        }\n"
            "        text(is_provided(guarded_ternary) ? f\"{guarded_ternary}\" : \"fallback\")\n"
            "    }\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        self.assertIn("inout unguarded_expr: Bool? = state(null),", res.migrated)
        self.assertIn("inout unguarded_fmt: String? = state(null),", res.migrated)
        self.assertIn("inout unguarded_slot: RowKey? = state(null),", res.migrated)
        self.assertIn("inout unguarded_else: String? = state(null),", res.migrated)
        self.assertIn("inout unguarded_default_ref: Bool? = state(null),", res.migrated)
        self.assertIn("inout? guarded_if: String?,", res.migrated)
        self.assertIn("inout? guarded_ternary: String?,", res.migrated)
        self.assertIn("inout? pure_relay: RowKey?,", res.migrated)
        unguarded_advisories = [
            m for m in res.manual_items if m.category == "inout-nullable-unguarded-read"
        ]
        self.assertEqual(len(unguarded_advisories), 5, res.manual_items)
        self.assertIdempotent(res.migrated)

    def test_p2_1_bare_nullable_inout_with_optional_ops_emits_manual_review_hint(self) -> None:
        src = (
            "@fret(1)\n"
            "component Accordion(inout expanded: RowKey?, inout open: Bool) {\n"
            "    col(expanded <=>? expanded, open <=> open)\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table)
        self.assertEqual(res.migrated, src)
        self.assertFalse(res.changed)
        hints = [m for m in res.manual_items if m.category == "inout-nullable-relay-check"]
        self.assertEqual(len(hints), 1, res.manual_items)
        self.assertIn("expanded", hints[0].message)

    def test_p1_4_qualified_calls_child_components_and_per_controller_enum_scoping(self) -> None:
        src = (
            "@fret(1)\n"
            "export component ScopedEnums() wraps headless::Tabs {\n"
            "    flow(orientation: \"horizontal\", presentation: \"embedded\") {\n"
            "        tabs::Label(orientation: \"horizontal\")\n"
            "        Child(orientation: \"horizontal\")\n"
            "        text::Label(\"keep\", selectable: false)\n"
            "        text(\"strip\", selectable: false)\n"
            "        command_palette(presentation: \"embedded\")\n"
            "    }\n"
            "}\n"
            "export component RootChildWrapper() wraps headless::Tabs {\n"
            "    Child(orientation: \"vertical\")\n"
            "}\n"
        )
        res = mod.migrate_source(src, self.table, clean_defaults=True)
        # Confirmed Tabs root rewrites `orientation` (allowed on Tabs) but NOT `presentation` (not on Tabs!).
        self.assertIn('flow(orientation: .horizontal, presentation: "embedded")', res.migrated)
        # Qualified calls and nested child components are NEVER falsely rewritten.
        self.assertIn('tabs::Label(orientation: "horizontal")', res.migrated)
        self.assertIn('Child(orientation: "horizontal")', res.migrated)
        self.assertIn('text::Label("keep", selectable: false)', res.migrated)
        # Unqualified native `text(...)` and `command_palette(...)` ARE migrated.
        self.assertIn('text("strip")', res.migrated)
        self.assertIn("command_palette(presentation: .embedded)", res.migrated)
        # Direct uppercase root child inside `wraps headless::Tabs` is NOT rewritten, reported as ambiguous manual item.
        self.assertIn('Child(orientation: "vertical")', res.migrated)
        self.assertTrue(
            any(m.category == "ambiguous-enum-prop" for m in res.manual_items),
            res.manual_items,
        )
        self.assertIdempotent(res.migrated, clean_defaults=True)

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
        res_off = mod.migrate_source(src, self.table, clean_defaults=False)
        self.assertFalse(res_off.changed)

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
            "    inout relayed: Bool? = null,\r\n"
            ") wraps headless::Button {\r\n"
            "    col(flag <=>? relayed) {\r\n"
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
        # `x` is read unguarded in f"{x}..." -> kept as `= state(null)`; `relayed` -> `inout?`.
        self.assertIn("    inout x: Bool? = state(null),\r\n", res.migrated)
        self.assertIn("    inout? relayed: Bool?,\r\n", res.migrated)
        self.assertIn("        button() @wire(headless::Button::Trigger)\r\n", res.migrated)
        self.assertEqual(res.migrated.count("\r\n"), src.count("\r\n"))
        self.assertIdempotent(res.migrated)


class TestCLIIntegration(unittest.TestCase):
    def test_p1_6_cli_write_preserves_exact_crlf_and_multiline_raw_string_bytes(self) -> None:
        sample = (
            "@fret(1)\r\n"
            "export component Sample(inout open: Bool? = null) wraps headless::Dialog {\r\n"
            "    col(open <=>? open) {\r\n"
            "        button() as part trigger\r\n"
            "        text(r#\"line1\r\n"
            "line2\n"
            "line3\"#)\r\n"
            "        text(\"Hi\", selectable: false)\r\n"
            "    }\r\n"
            "}\r\n"
        )
        expected = (
            "@fret(1)\r\n"
            "export component Sample(inout? open: Bool?) wraps headless::Dialog {\r\n"
            "    col(open <=>? open) {\r\n"
            "        button() @wire(headless::Dialog::Trigger)\r\n"
            "        text(r#\"line1\r\n"
            "line2\n"
            "line3\"#)\r\n"
            "        text(\"Hi\")\r\n"
            "    }\r\n"
            "}\r\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            fret_file = Path(tmp) / "sample.fret"
            fret_file.write_bytes(sample.encode("utf-8"))

            # 1. --check --diff does not modify bytes and exits 1.
            p_check = subprocess.run(
                [sys.executable, str(TOOLS_DIR / "migrate_adr0029.py"), "--check", "--diff", "--clean-defaults", str(fret_file)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(p_check.returncode, 1, p_check.stdout + p_check.stderr)
            self.assertIn("-export component Sample(inout open: Bool? = null)", p_check.stdout)
            self.assertIn("+export component Sample(inout? open: Bool?)", p_check.stdout)
            self.assertEqual(fret_file.read_bytes(), sample.encode("utf-8"))

            # 2. --write preserves exact UTF-8 bytes including CRLF and mixed-newline raw strings.
            p_write = subprocess.run(
                [sys.executable, str(TOOLS_DIR / "migrate_adr0029.py"), "--write", "--clean-defaults", str(fret_file)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(p_write.returncode, 0, p_write.stdout + p_write.stderr)
            self.assertEqual(fret_file.read_bytes(), expected.encode("utf-8"))

            # 3. Second --check exits 0 (strictly idempotent).
            p_second = subprocess.run(
                [sys.executable, str(TOOLS_DIR / "migrate_adr0029.py"), "--check", "--clean-defaults", str(fret_file)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(p_second.returncode, 0, p_second.stdout + p_second.stderr)
            self.assertIn("Files with changes: 0", p_second.stdout)

    def test_dry_run_idempotency_across_all_registries_without_modifying_files(self) -> None:
        reg_dir = REPO_ROOT / "registries"
        if not reg_dir.is_dir():
            self.skipTest("registries/ not present")
        table = mod.load_wire_table()
        files = mod.iter_fret_files([reg_dir])
        self.assertGreater(len(files), 100)
        for path in files:
            src = path.read_bytes().decode("utf-8")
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
