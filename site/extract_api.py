#!/usr/bin/env python3
"""Extract structured API reference metadata from Fret UI component registries.

Scans exported `@fret(1)` components across `@fret_ui/app`, `@fret_ui/studio`,
and `@fret_ui/game`, extracting props, defaults, events, slots, themeable parts,
headless controller bindings, and doc comments.

Usage:
  python3 site/extract_api.py --out /path/to/api-reference.json
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any

from highlight import highlight

ROOT = Path(__file__).resolve().parent.parent

REGISTRIES: tuple[tuple[str, str, str], ...] = (
    ("app", "@fret_ui/app", "registries/fret-ui-app/src"),
    ("studio", "@fret_ui/studio", "registries/fret-ui-studio/src"),
    ("game", "@fret_ui/game", "registries/fret-ui-game/src"),
)

# ---------------------------------------------------------------------------
# Comment / string-aware scanning helpers
# ---------------------------------------------------------------------------

def _skip_string(src: str, i: int) -> int:
    """Advance past a double-quoted or format/raw string starting at src[i]."""
    n = len(src)
    # Handle raw string r#"..."#
    if src[i] == "r" and i + 1 < n and src[i + 1] == "#":
        j = i + 1
        while j < n and src[j] == "#":
            j += 1
        if j < n and src[j] == '"':
            hashes = j - (i + 1)
            close = '"' + ("#" * hashes)
            end = src.find(close, j + 1)
            return n if end == -1 else end + len(close)
    # Handle f"..." or "..."
    if src[i] == "f" and i + 1 < n and src[i + 1] == '"':
        i += 1
    if src[i] != '"':
        return i + 1
    i += 1
    while i < n:
        ch = src[i]
        if ch == "\\":
            i += 2
            continue
        if ch == '"':
            return i + 1
        i += 1
    return n


def _skip_block_comment(src: str, i: int) -> int:
    """Advance past a possibly nested /* ... */ block comment."""
    n = len(src)
    depth = 1
    i += 2
    while i < n and depth > 0:
        if src[i : i + 2] == "/*":
            depth += 1
            i += 2
        elif src[i : i + 2] == "*/":
            depth -= 1
            i += 2
        else:
            i += 1
    return i


def _skip_line_comment(src: str, i: int) -> int:
    nl = src.find("\n", i)
    return len(src) if nl == -1 else nl


def _skip_ws_and_comments(src: str, i: int) -> int:
    n = len(src)
    while i < n:
        ch = src[i]
        if ch.isspace():
            i += 1
        elif src[i : i + 2] == "//":
            i = _skip_line_comment(src, i)
        elif src[i : i + 2] == "/*":
            i = _skip_block_comment(src, i)
        else:
            break
    return i


def _find_matching(src: str, start: int, open_ch: str, close_ch: str) -> int:
    """Find the index of the matching close_ch for open_ch at src[start], or -1."""
    n = len(src)
    depth = 0
    i = start
    while i < n:
        ch = src[i]
        if src[i : i + 2] == "//":
            i = _skip_line_comment(src, i)
            continue
        if src[i : i + 2] == "/*":
            i = _skip_block_comment(src, i)
            continue
        if ch == '"' or (ch == "f" and i + 1 < n and src[i + 1] == '"') or (
            ch == "r" and i + 1 < n and src[i + 1] == "#"
        ):
            i = _skip_string(src, i)
            continue
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1


def _strip_comments(text: str) -> str:
    """Remove // and /* */ comments while preserving string literals."""
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if text[i : i + 2] == "//":
            i = _skip_line_comment(text, i)
            continue
        if text[i : i + 2] == "/*":
            i = _skip_block_comment(text, i)
            out.append(" ")
            continue
        if ch == '"' or (ch == "f" and i + 1 < n and text[i + 1] == '"') or (
            ch == "r" and i + 1 < n and text[i + 1] == "#"
        ):
            end = _skip_string(text, i)
            out.append(text[i:end])
            i = end
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _split_top_level(text: str, sep: str = ",") -> list[str]:
    """Split text on `sep` only at depth 0 of (), [], {}, <> outside strings."""
    parts: list[str] = []
    buf: list[str] = []
    depth_paren = 0
    depth_brack = 0
    depth_brace = 0
    depth_angle = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if text[i : i + 2] == "//":
            i = _skip_line_comment(text, i)
            continue
        if text[i : i + 2] == "/*":
            i = _skip_block_comment(text, i)
            buf.append(" ")
            continue
        if ch == '"' or (ch == "f" and i + 1 < n and text[i + 1] == '"') or (
            ch == "r" and i + 1 < n and text[i + 1] == "#"
        ):
            end = _skip_string(text, i)
            buf.append(text[i:end])
            i = end
            continue
        if ch == "(":
            depth_paren += 1
        elif ch == ")":
            depth_paren = max(0, depth_paren - 1)
        elif ch == "[":
            depth_brack += 1
        elif ch == "]":
            depth_brack = max(0, depth_brack - 1)
        elif ch == "{":
            depth_brace += 1
        elif ch == "}":
            depth_brace = max(0, depth_brace - 1)
        elif ch == "<" and text[i : i + 2] not in ("<=", "<-"):
            depth_angle += 1
        elif ch == ">" and depth_angle > 0 and (i == 0 or text[i - 1] not in ("=", "-")):
            depth_angle -= 1

        if (
            ch == sep
            and depth_paren == 0
            and depth_brack == 0
            and depth_brace == 0
            and depth_angle == 0
        ):
            segment = "".join(buf).strip()
            if segment:
                parts.append(segment)
            buf = []
            i += 1
            continue
        buf.append(ch)
        i += 1
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return parts


def _find_top_level_char(text: str, target: str) -> int:
    """Find first occurrence of `target` outside strings, comments, and brackets."""
    depth_paren = 0
    depth_brack = 0
    depth_brace = 0
    depth_angle = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if text[i : i + 2] == "//":
            i = _skip_line_comment(text, i)
            continue
        if text[i : i + 2] == "/*":
            i = _skip_block_comment(text, i)
            continue
        if ch == '"' or (ch == "f" and i + 1 < n and text[i + 1] == '"') or (
            ch == "r" and i + 1 < n and text[i + 1] == "#"
        ):
            i = _skip_string(text, i)
            continue
        if (
            ch == target
            and depth_paren == 0
            and depth_brack == 0
            and depth_brace == 0
            and depth_angle == 0
        ):
            # Avoid matching :: when looking for : or == / => when looking for =
            if target == ":" and (
                (i + 1 < n and text[i + 1] == ":") or (i > 0 and text[i - 1] == ":")
            ):
                i += 1
                continue
            if target == "=" and (
                (i + 1 < n and text[i + 1] in ("=", ">"))
                or (i > 0 and text[i - 1] in ("=", "!", "<", ">"))
            ):
                i += 1
                continue
            return i
        if ch == "(":
            depth_paren += 1
        elif ch == ")":
            depth_paren = max(0, depth_paren - 1)
        elif ch == "[":
            depth_brack += 1
        elif ch == "]":
            depth_brack = max(0, depth_brack - 1)
        elif ch == "{":
            depth_brace += 1
        elif ch == "}":
            depth_brace = max(0, depth_brace - 1)
        elif ch == "<" and text[i : i + 2] not in ("<=", "<-"):
            depth_angle += 1
        elif ch == ">" and depth_angle > 0 and (i == 0 or text[i - 1] not in ("=", "-")):
            depth_angle -= 1
        i += 1
    return -1


def _collapse_ws(text: str) -> str:
    return re.sub(r"\s+", " ", text).strip()


# ---------------------------------------------------------------------------
# Component element parsers
# ---------------------------------------------------------------------------

def _leading_doc_comment(src: str, pos: int) -> str:
    """Collect contiguous leading `///` doc comments immediately above `pos`."""
    line_start = src.rfind("\n", 0, pos)
    cursor = line_start
    lines: list[str] = []
    while cursor > 0:
        prev_nl = src.rfind("\n", 0, cursor)
        line = src[prev_nl + 1 : cursor].strip()
        if line.startswith("///"):
            lines.append(line[3:].strip())
            cursor = prev_nl
        elif line == "" and not lines:
            cursor = prev_nl
        else:
            break
    lines.reverse()
    return "\n".join(lines).strip()


def _parse_props(param_blob: str) -> list[dict[str, Any]]:
    props: list[dict[str, Any]] = []
    for raw in _split_top_level(param_blob, ","):
        cleaned = _strip_comments(raw).strip()
        if not cleaned:
            continue
        spread = False
        inout: bool | str = False
        if cleaned.startswith("..."):
            spread = True
            cleaned = cleaned[3:].strip()
        elif re.match(r"^inout\?\s+", cleaned):
            inout = "optional"
            cleaned = re.sub(r"^inout\?\s+", "", cleaned)
        elif re.match(r"^inout\b", cleaned):
            inout = True
            cleaned = re.sub(r"^inout\s+", "", cleaned)

        colon = _find_top_level_char(cleaned, ":")
        if colon == -1:
            props.append({
                "name": _collapse_ws(cleaned),
                "type": "",
                "default": None,
                "spread": spread,
                "inout": inout,
            })
            continue

        name = _collapse_ws(cleaned[:colon])
        rhs = cleaned[colon + 1 :].strip()
        eq = _find_top_level_char(rhs, "=")
        if eq == -1:
            prop_type = _collapse_ws(rhs)
            default_val: str | None = None
        else:
            prop_type = _collapse_ws(rhs[:eq])
            default_val = _collapse_ws(rhs[eq + 1 :])

        props.append({
            "name": name,
            "type": prop_type,
            "default": default_val,
            "spread": spread,
            "inout": inout,
        })
    return props


def _parse_events(body: str) -> list[dict[str, str]]:
    """Extract `event name(sig)` and `export on ...` declarations from component body."""
    clean = _strip_comments(body)
    events: list[dict[str, str]] = []
    seen: set[str] = set()

    # Match `event foo(...)`
    for m in re.finditer(r"(?<![A-Za-z0-9_])event\s+([A-Za-z_]\w*)\s*\(", clean):
        name = m.group(1)
        paren_start = m.end() - 1
        paren_end = _find_matching(clean, paren_start, "(", ")")
        sig = _collapse_ws(clean[paren_start + 1 : paren_end]) if paren_end != -1 else ""
        if name not in seen:
            seen.add(name)
            events.append({"name": name, "signature": f"({sig})"})

    # Match `export on { a, b }`
    for m in re.finditer(r"(?<![A-Za-z0-9_])export\s+on\s*\{([^}]*)\}", clean):
        for item in _split_top_level(m.group(1), ","):
            name = item.split("=")[0].strip()
            if name and re.fullmatch(r"[A-Za-z_]\w*", name) and name not in seen:
                seen.add(name)
                events.append({"name": name, "signature": "()"})

    # Match `export on foo` (single forwarded event)
    for m in re.finditer(r"(?<![A-Za-z0-9_])export\s+on\s+([A-Za-z_]\w*)\b", clean):
        name = m.group(1)
        if name not in seen:
            seen.add(name)
            events.append({"name": name, "signature": "()"})

    return events


def _parse_slots(body: str) -> list[str]:
    """Extract slot names from `slot foo`, `slot { ... }`, `export slot { ... }`, `export slot foo`."""
    clean = _strip_comments(body)
    slots: list[str] = []
    seen: set[str] = set()

    def add(name: str) -> None:
        if name and name not in seen:
            seen.add(name)
            slots.append(name)

    # `export slot { content, face, ... }`
    for m in re.finditer(r"(?<![A-Za-z0-9_])export\s+slot\s*\{([^}]*)\}", clean):
        for item in _split_top_level(m.group(1), ","):
            alias = item.split("=")[0].strip()
            if alias and re.fullmatch(r"[A-Za-z_]\w*", alias):
                add(alias)

    # `export slot name`
    for m in re.finditer(r"(?<![A-Za-z0-9_])export\s+slot\s+([A-Za-z_]\w*)\b", clean):
        add(m.group(1))

    # `slot name` or default `slot` (at statement boundary, not `export slot` or `fill ...` or `item.slot`)
    for m in re.finditer(r"(?m)^\s*slot(?:\s+([A-Za-z_]\w*))?(?:\s*\([^)]*\))?(?:\s*\{|\s*$)", clean):
        name = m.group(1) or "default"
        add(name)

    return slots


def _parse_parts(body: str) -> list[dict[str, str]]:
    """Extract themeable parts from `as export part ...` and `export part ...`."""
    clean = _strip_comments(body)
    parts: list[dict[str, str]] = []
    seen: set[str] = set()

    def add(name: str, skin: str) -> None:
        if name and name not in seen:
            seen.add(name)
            parts.append({"name": name, "skin": _collapse_ws(skin)})

    # 1. `as export part name [= target][: Skin<...>]`
    for m in re.finditer(
        r"(?<![A-Za-z0-9_])as\s+export\s+part\s+([A-Za-z_]\w*)(?:\s*=\s*[A-Za-z_]\w*)?(?:\s*:\s*(Skin\s*<[^>]*>|[A-Za-z_][\w:]*))?",
        clean,
    ):
        add(m.group(1), m.group(2) or "forwarded")

    # 2. `export part { a, b = target_b, ... }`
    for m in re.finditer(r"(?<![A-Za-z0-9_])export\s+part\s*\{([^}]*)\}", clean):
        for item in _split_top_level(m.group(1), ","):
            # Could be `item` or `indicator = radio_indicator` or `root: Skin<Paint>`
            colon = _find_top_level_char(item, ":")
            skin = ""
            lhs = item
            if colon != -1:
                lhs = item[:colon].strip()
                skin = item[colon + 1 :].strip()
            name = lhs.split("=")[0].strip()
            if name and re.fullmatch(r"[A-Za-z_]\w*", name):
                add(name, skin or "forwarded")

    # 3. Standalone `export part name [= target][: Skin<...>]` (not preceded by `as `)
    for m in re.finditer(
        r"(?<!\bas\s)(?<![A-Za-z0-9_])export\s+part\s+([A-Za-z_]\w*)(?:\s*=\s*[A-Za-z_]\w*)?(?:\s*:\s*(Skin\s*<[^>]*>|[A-Za-z_][\w:]*))?",
        clean,
    ):
        add(m.group(1), m.group(2) or "forwarded")

    return parts


def parse_file_components(
    path: Path, *, root: Path, kit: str, package: str
) -> list[dict[str, Any]]:
    """Parse all public `export component` declarations from a single `.fret` file."""
    src = path.read_text(encoding="utf-8")
    rel = path.relative_to(root).as_posix()
    components: list[dict[str, Any]] = []

    # Find public `export component` (exclude `export(package) component`)
    pattern = re.compile(
        r"(?m)^[ \t]*export[ \t]+component[ \t]+([A-Za-z_]\w*)"
    )
    for match in pattern.finditer(src):
        name = match.group(1)
        pos = match.end()
        pos = _skip_ws_and_comments(src, pos)

        # Optional generic parameters `<T, K>`
        generics = ""
        if pos < len(src) and src[pos] == "<":
            end_gen = _find_matching(src, pos, "<", ">")
            if end_gen == -1:
                continue
            generics = _collapse_ws(src[pos : end_gen + 1])
            pos = _skip_ws_and_comments(src, end_gen + 1)

        # Parameter list `(...)`
        if pos >= len(src) or src[pos] != "(":
            continue
        paren_end = _find_matching(src, pos, "(", ")")
        if paren_end == -1:
            continue
        param_blob = src[pos + 1 : paren_end]
        pos = _skip_ws_and_comments(src, paren_end + 1)

        # Optional `wraps headless::...`
        wraps: str | None = None
        wraps_match = re.match(r"wraps\s+([A-Za-z_][\w:]*)", src[pos:])
        if wraps_match:
            wraps = wraps_match.group(1)
            pos = _skip_ws_and_comments(src, pos + wraps_match.end())

        # Component body `{ ... }`
        if pos >= len(src) or src[pos] != "{":
            continue
        brace_end = _find_matching(src, pos, "{", "}")
        if brace_end == -1:
            continue
        body = src[pos + 1 : brace_end]

        line_no = src.count("\n", 0, match.start()) + 1
        doc = _leading_doc_comment(src, match.start())

        components.append({
            "name": name,
            "generics": generics,
            "kit": kit,
            "package": package,
            "source": rel,
            "line": line_no,
            "doc": doc,
            "wraps": wraps,
            "props": _parse_props(param_blob),
            "events": _parse_events(body),
            "slots": _parse_slots(body),
            "parts": _parse_parts(body),
        })

    return components


def extract_api_reference(root: Path = ROOT) -> dict[str, Any]:
    """Extract API reference metadata for all exported UI kit components."""
    all_components: list[dict[str, Any]] = []
    by_kit: dict[str, int] = {}

    for kit, package, rel_dir in REGISTRIES:
        src_dir = root / rel_dir
        if not src_dir.is_dir():
            continue
        count = 0
        for fret_file in sorted(src_dir.rglob("*.fret")):
            found = parse_file_components(fret_file, root=root, kit=kit, package=package)
            all_components.extend(found)
            count += len(found)
        by_kit[kit] = count

    # Index by `kit:Name` and also deduplicated `Name` (preferring non-compound top-level)
    by_name: dict[str, dict[str, Any]] = {}
    by_kit_name: dict[str, dict[str, Any]] = {}
    for comp in all_components:
        key = f"{comp['kit']}:{comp['name']}"
        # Prefer shorter source path (top-level component wrapper over internal compound file)
        prev = by_kit_name.get(key)
        if prev is None or len(comp["source"]) < len(prev["source"]):
            by_kit_name[key] = comp
        prev_global = by_name.get(comp["name"])
        if prev_global is None or len(comp["source"]) < len(prev_global["source"]):
            by_name[comp["name"]] = comp

    return {
        "schema": 1,
        "summary": {
            "total": len(all_components),
            "unique_names": len(by_name),
            "by_kit": by_kit,
        },
        "components": by_kit_name,
    }


def highlight_catalog_snippets(site_components_dir: Path) -> dict[str, str]:
    """Highlight live `.fret` preview files under `site/components/previews/`."""
    previews_dir = site_components_dir / "previews"
    highlighted: dict[str, str] = {}
    if not previews_dir.is_dir():
        return highlighted

    for path in sorted(previews_dir.glob("*.fret")):
        source = path.read_text(encoding="utf-8")
        highlighted[path.stem] = highlight(source, "fret", numbered=True)
    return highlighted


def build_components_manifest(root: Path, out_dir: Path) -> dict[str, Any]:
    """Generate `components/api-reference.json` and `components/snippets.json` into `out_dir`.

    Designed to be called directly by `site/build_site.py`.
    """
    comp_out = out_dir / "components"
    comp_out.mkdir(parents=True, exist_ok=True)

    api_ref = extract_api_reference(root)
    (comp_out / "api-reference.json").write_text(
        json.dumps(api_ref, ensure_ascii=False, separators=(",", ":")) + "\n",
        encoding="utf-8",
    )

    snippets_src = root / "site/components"
    highlighted = highlight_catalog_snippets(snippets_src)
    if highlighted:
        (comp_out / "snippets.json").write_text(
            json.dumps(highlighted, ensure_ascii=False, separators=(",", ":")) + "\n",
            encoding="utf-8",
        )

    return api_ref


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--out",
        type=Path,
        default=None,
        help="Write JSON API reference to this file path (prints summary to stdout).",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Repository root directory.",
    )
    args = parser.parse_args()

    data = extract_api_reference(args.root.resolve())
    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(
            json.dumps(data, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
        print(
            f"Extracted {data['summary']['total']} components "
            f"({data['summary']['by_kit']}) -> {args.out}"
        )
    else:
        print(json.dumps(data["summary"], indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
