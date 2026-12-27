#!/usr/bin/env python3
"""Idempotent, lossless ADR-0029 codemod for `@fret(1)` source modules.

Parses:
- `crates/fret-compiler/src/hir/wire_table.rs` (50-controller canonical wire table)
- `crates/fret-loader/src/schema.rs` (`CONTROLLER_KEYWORDS` + `controller_keywords`)
- `crates/fret-base/src/controls/**` (per-controller `ControlSpec` enum properties)
- `crates/fret-data/src/schema.rs` (`BUILTIN_TAGS`)
directly at runtime as single sources of truth. Uses a lossless `@fret(1)` lexer and
exact UTF-8 byte I/O so strings, raw strings, format strings, comments, whitespace,
and CRLF/LF/mixed line endings are preserved byte-for-byte.
"""

from __future__ import annotations

import argparse
import difflib
import re
import sys
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterable, Sequence

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_WIRE_TABLE = REPO_ROOT / "crates" / "fret-compiler" / "src" / "hir" / "wire_table.rs"
DEFAULT_SCHEMA_RS = REPO_ROOT / "crates" / "fret-loader" / "src" / "schema.rs"
DEFAULT_CONTROLS_DIR = REPO_ROOT / "crates" / "fret-base" / "src" / "controls"
DEFAULT_DATA_SCHEMA_RS = REPO_ROOT / "crates" / "fret-data" / "src" / "schema.rs"

# Additional built-in headless string enum props beyond `CONTROLLER_KEYWORDS`.
EXTRA_ENUM_PROPS: dict[str, frozenset[str]] = {
    "presentation": frozenset({"embedded", "modal"}),
}

# Built-in fallback if `schema.rs` cannot be located (e.g. standalone unit invocation).
FALLBACK_ENUM_PROPS: dict[str, frozenset[str]] = {
    "orientation": frozenset({"horizontal", "vertical"}),
    "value_unit": frozenset({"ratio", "pixels"}),
    "collision": frozenset({"none", "push", "swap"}),
    "activation": frozenset({"automatic", "manual"}),
    "visibility": frozenset({"always", "hover", "scrolling"}),
    "pattern": frozenset({"numeric", "alphanumeric", "any"}),
    "selection_fallback": frozenset({"adjacent", "recent"}),
    "keep_lifecycle": frozenset({"keep", "release", "destroy"}),
    "indicator_space": frozenset({"layout", "transformed"}),
    "cue_haptic": frozenset({
        "none", "light", "medium", "heavy", "selection", "success", "warning", "error",
    }),
    "side": frozenset({"top", "right", "bottom", "left", "start", "end"}),
    "align": frozenset({"start", "center", "end"}),
    "snap_align": frozenset({"start", "center", "end"}),
    "placement": frozenset({
        "top", "top_start", "top_end",
        "bottom", "bottom_start", "bottom_end",
        "left", "left_start", "left_end",
        "right", "right_start", "right_end",
        "start", "start_top", "start_bottom",
        "end", "end_top", "end_bottom",
    }),
    "swipe_direction": frozenset({"left", "right", "up", "down"}),
    "selection_mode": frozenset({"single", "multiple"}),
    "collision_detection": frozenset({"closest_center", "closest_corners", "pointer_within"}),
    "displacement": frozenset({"transform", "indicator", "none"}),
    **EXTRA_ENUM_PROPS,
}

# Built-in primitive host tags that may serve as the wrapped root of `wraps headless::<Controller>`.
EXTRA_PRIMITIVE_TAGS: frozenset[str] = frozenset({
    "box", "row", "col", "flow", "stack", "grid", "grid_lanes", "frame",
    "spacer", "divider", "scroll", "scroll_view", "host_slot", "button",
    "text", "rich_text", "text_input", "text_area", "sprite", "nine_slice",
    "viewport", "icon", "image", "canvas", "surface", "layer", "svg", "custom",
})


# ---------------------------------------------------------------------------
# SSOT parsers (wire_table.rs + schema.rs + fret-base controls + BUILTIN_TAGS)
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class WireRoleInfo:
    sub_id: int
    nominal: str
    key: str
    cardinality: str
    placement: str


@dataclass(frozen=True)
class ControllerInfo:
    id: int
    name: str
    tag: str
    roles_by_key: dict[str, WireRoleInfo]
    roles_by_nominal: dict[str, WireRoleInfo]
    enum_props: dict[str, frozenset[str]] = field(default_factory=dict)


@dataclass(frozen=True)
class WireTable:
    by_name: dict[str, ControllerInfo]
    by_tag: dict[str, ControllerInfo]
    enum_props: dict[str, frozenset[str]]
    builtin_primitives: frozenset[str] = EXTRA_PRIMITIVE_TAGS


_CATALOG_BLOCK_RE = re.compile(r"catalog!\s*\{(.*)\}", re.DOTALL)
_CONTROLLER_ENTRY_RE = re.compile(
    r'(\d+)\s+([A-Za-z_][A-Za-z0-9_]*)\s+"([^"]+)"\s*\{([^}]*)\}',
    re.DOTALL,
)
_ROLE_ENTRY_RE = re.compile(
    r'(\d+)\s+([A-Za-z_][A-Za-z0-9_]*)\s+"([^"]+)"\s+([A-Za-z_][A-Za-z0-9_]*)\s*,\s*'
    r'([^,]+?)\s*,\s*[A-Za-z_][A-Za-z0-9_]*\s*,\s*\[[^\]]*\]\s*,\s*(?:true|false)\s*;'
)


def _read_utf8_exact(path: Path) -> str:
    return path.read_bytes().decode("utf-8")


def _load_schema_keyword_consts(
    schema_path: Path = DEFAULT_SCHEMA_RS,
) -> tuple[dict[str, frozenset[str]], dict[str, frozenset[str]]]:
    """Return `(consts_by_ident, props_by_name)` parsed from `crates/fret-loader/src/schema.rs`."""
    if not schema_path.is_file():
        return {}, dict(FALLBACK_ENUM_PROPS)

    text = _read_utf8_exact(schema_path)
    # 1. Extract AnchorPlacementKeyword::SIDED_NAMES (all except Center).
    placement_names: list[str] = []
    placement_match = re.search(
        r"pub\s+enum\s+AnchorPlacementKeyword\s*\{([^}]*)\}",
        text,
        re.DOTALL,
    )
    if placement_match:
        for variant, lit in re.findall(r'([A-Za-z_]\w*)\s*=>\s*"([^"]+)"', placement_match.group(1)):
            if variant != "Center":
                placement_names.append(lit)

    # 2. Extract constants inside `pub mod controller_keywords { ... }`.
    consts: dict[str, frozenset[str]] = {}
    mod_match = re.search(r"pub\s+mod\s+controller_keywords\s*\{(.*?)\n\}", text, re.DOTALL)
    if mod_match:
        mod_body = mod_match.group(1)
        for cname, rhs in re.findall(
            r"pub\s+const\s+([A-Z0-9_]+)\s*:\s*&\[&str\]\s*=\s*(.*?);",
            mod_body,
            re.DOTALL,
        ):
            if "AnchorPlacementKeyword::SIDED_NAMES" in rhs:
                consts[cname] = frozenset(placement_names)
            else:
                consts[cname] = frozenset(re.findall(r'"([^"]+)"', rhs))

    # 3. Extract `pub const CONTROLLER_KEYWORDS`.
    props: dict[str, frozenset[str]] = {}
    ck_match = re.search(
        r"pub\s+const\s+CONTROLLER_KEYWORDS\s*:\s*&\[\(&str,\s*&\[&str\]\)\]\s*=\s*&\[(.*?)\];",
        text,
        re.DOTALL,
    )
    if ck_match:
        for prop_name, const_name in re.findall(
            r'\(\s*"([^"]+)"\s*,\s*controller_keywords::([A-Z0-9_]+)\s*,?\s*\)',
            ck_match.group(1),
        ):
            values = consts.get(const_name)
            if values:
                props[prop_name] = values

    if not props:
        return consts, dict(FALLBACK_ENUM_PROPS)

    for key, vals in EXTRA_ENUM_PROPS.items():
        props.setdefault(key, vals)
    return consts, props


def load_enum_props(schema_path: Path = DEFAULT_SCHEMA_RS) -> dict[str, frozenset[str]]:
    """Parse `CONTROLLER_KEYWORDS` from `crates/fret-loader/src/schema.rs`."""
    _, props = _load_schema_keyword_consts(schema_path)
    return props


def _scan_balanced_stmt(text: str, start: int) -> int:
    """Scan from `start` to the first top-level `;` outside strings, comments, and `()[]{}`."""
    i = start
    n = len(text)
    depth = 0
    while i < n:
        ch = text[i]
        if text.startswith("//", i):
            nl = text.find("\n", i)
            i = n if nl < 0 else nl + 1
            continue
        if text.startswith("/*", i):
            end = text.find("*/", i + 2)
            i = n if end < 0 else end + 2
            continue
        if ch == '"':
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth = max(0, depth - 1)
        elif ch == ";" and depth == 0:
            return i
        i += 1
    return n


def _extract_inline_enum_props(
    snippet: str,
    consts: dict[str, frozenset[str]],
    global_props: dict[str, frozenset[str]],
) -> dict[str, frozenset[str]]:
    found: dict[str, frozenset[str]] = {}
    for m in re.finditer(
        r'PropSpec::new\(\s*"([^"]+)"\s*,\s*PropType::Enum\([^)]*controller_keywords::([A-Z0-9_]+)\s*\)',
        snippet,
        re.DOTALL,
    ):
        surface_key = m.group(1).replace("-", "_")
        cname = m.group(2)
        vals = consts.get(cname) or global_props.get(surface_key)
        if vals:
            found[surface_key] = vals
    if re.search(r'PropSpec::new\(\s*"presentation"\s*,', snippet):
        found["presentation"] = EXTRA_ENUM_PROPS["presentation"]
    return found


def load_controller_enum_props(
    controls_dir: Path = DEFAULT_CONTROLS_DIR,
    consts: dict[str, frozenset[str]] | None = None,
    global_props: dict[str, frozenset[str]] | None = None,
) -> dict[str, dict[str, frozenset[str]]]:
    """Parse per-controller allowed enum props from `crates/fret-base/src/controls/`."""
    consts = consts or {}
    global_props = global_props or FALLBACK_ENUM_PROPS
    if not controls_dir.is_dir():
        return {}

    per_tag: dict[str, dict[str, frozenset[str]]] = {}
    for rs_path in sorted(controls_dir.rglob("*.rs")):
        text = _read_utf8_exact(rs_path)
        if "ControlSpec" not in text:
            continue

        single_props: dict[str, dict[str, frozenset[str]]] = {}
        slice_props: dict[str, dict[str, frozenset[str]]] = {}

        # 1. Single `const NAME: PropSpec = ...;`
        for m in re.finditer(r"\bconst\s+([A-Z0-9_]+)\s*:\s*PropSpec\s*=", text):
            cname = m.group(1)
            end = _scan_balanced_stmt(text, m.end())
            body = text[m.end():end]
            extracted = _extract_inline_enum_props(body, consts, global_props)
            if extracted:
                single_props[cname] = extracted

        # 2. Slice/array `const NAME: &[PropSpec] = ...;` or `const NAME: [PropSpec; N] = ...;`
        for m in re.finditer(
            r"\bconst\s+([A-Z0-9_]+)\s*:\s*(?:&\[PropSpec\]|\[PropSpec\s*;\s*\d+\])\s*=",
            text,
        ):
            cname = m.group(1)
            end = _scan_balanced_stmt(text, m.end())
            body = text[m.end():end]
            extracted = _extract_inline_enum_props(body, consts, global_props)
            for ident in re.findall(r"\b([A-Z][A-Z0-9_]+)\b", body):
                if ident in single_props:
                    extracted.update(single_props[ident])
                if ident in slice_props:
                    extracted.update(slice_props[ident])
            slice_props[cname] = extracted

        # 3. `ControlSpec` constants (resolve inheritance like `..SHEET` or `..MENU` in declaration order).
        spec_props_by_const: dict[str, dict[str, frozenset[str]]] = {}
        for m in re.finditer(r"\bconst\s+([A-Z0-9_]+)\s*:\s*ControlSpec\s*=", text):
            spec_name = m.group(1)
            end = _scan_balanced_stmt(text, m.end())
            body = text[m.end():end]

            tag_match = (
                re.search(r'\btag\s*:\s*"([^"]+)"', body)
                or re.search(r'\boverlay_spec\(\s*"([^"]+)"', body)
                or re.search(r'ControlSpec::leaf\(\s*"([^"]+)"', body)
            )
            props_map: dict[str, frozenset[str]] = {}

            # Check base `..BASE` / `..overlay_spec(...)` first so explicit `properties:` overrides/extends it.
            if "overlay_spec(" in body and "PROPERTIES" in slice_props:
                props_map.update(slice_props["PROPERTIES"])
            base_match = re.search(r"\.\.\s*([A-Z][A-Z0-9_]+)\b", body)
            if base_match and base_match.group(1) in spec_props_by_const:
                props_map.update(spec_props_by_const[base_match.group(1)])

            prop_field = re.search(r"\bproperties\s*:", body)
            if prop_field:
                # Extract the value expression of `properties: <expr>` up to next top-level `,` or `}`.
                p_start = prop_field.end()
                i = p_start
                depth = 0
                while i < len(body):
                    ch = body[i]
                    if ch in "([{":
                        depth += 1
                    elif ch in ")]}":
                        if depth == 0:
                            break
                        depth -= 1
                    elif ch == "," and depth == 0:
                        break
                    i += 1
                prop_expr = body[p_start:i]
                explicit_props = _extract_inline_enum_props(prop_expr, consts, global_props)
                for ident in re.findall(r"\b([A-Z][A-Z0-9_]+)\b", prop_expr):
                    if ident in single_props:
                        explicit_props.update(single_props[ident])
                    if ident in slice_props:
                        explicit_props.update(slice_props[ident])
                props_map = explicit_props

            spec_props_by_const[spec_name] = props_map
            if tag_match:
                per_tag[tag_match.group(1)] = dict(props_map)

    return per_tag


def load_builtin_primitives(data_schema_path: Path = DEFAULT_DATA_SCHEMA_RS) -> frozenset[str]:
    """Parse `BUILTIN_TAGS` from `crates/fret-data/src/schema.rs` merged with layout aliases."""
    tags = set(EXTRA_PRIMITIVE_TAGS)
    if data_schema_path.is_file():
        text = _read_utf8_exact(data_schema_path)
        m = re.search(r"pub\s+const\s+BUILTIN_TAGS\s*:\s*&\[TagSpec\]\s*=\s*&\[(.*?)\n\];", text, re.DOTALL)
        if m:
            for raw_tag in re.findall(r'TagSpec::new\(\s*"([^"]+)"', m.group(1)):
                tags.add(raw_tag.replace("-", "_"))
    return frozenset(tags)


def load_wire_table(
    wire_table_path: Path = DEFAULT_WIRE_TABLE,
    schema_path: Path = DEFAULT_SCHEMA_RS,
    controls_dir: Path = DEFAULT_CONTROLS_DIR,
    data_schema_path: Path = DEFAULT_DATA_SCHEMA_RS,
) -> WireTable:
    """Parse the 50-controller canonical wire table directly from `wire_table.rs`."""
    text = _read_utf8_exact(wire_table_path)
    catalog_match = _CATALOG_BLOCK_RE.search(text)
    if not catalog_match:
        raise ValueError(f"Could not find `catalog! {{ ... }}` in {wire_table_path}")

    consts, global_enum_props = _load_schema_keyword_consts(schema_path)
    per_tag_enum_props = load_controller_enum_props(controls_dir, consts, global_enum_props)
    # Include any controller-specific prop names discovered in `crates/fret-base/src/controls/` (e.g. `snap_align`).
    merged_global_props = dict(global_enum_props)
    for cmap in per_tag_enum_props.values():
        for k, v in cmap.items():
            merged_global_props.setdefault(k, v)

    by_name: dict[str, ControllerInfo] = {}
    by_tag: dict[str, ControllerInfo] = {}
    has_controls_ssot = bool(per_tag_enum_props)

    for cm in _CONTROLLER_ENTRY_RE.finditer(catalog_match.group(1)):
        cid = int(cm.group(1))
        cname = cm.group(2)
        ctag = cm.group(3)
        rbody = cm.group(4)
        roles_by_key: dict[str, WireRoleInfo] = {}
        roles_by_nominal: dict[str, WireRoleInfo] = {}
        for rm in _ROLE_ENTRY_RE.finditer(rbody):
            role = WireRoleInfo(
                sub_id=int(rm.group(1)),
                nominal=rm.group(2),
                key=rm.group(3),
                cardinality=rm.group(4),
                placement=rm.group(5).strip(),
            )
            roles_by_key[role.key] = role
            roles_by_nominal[role.nominal] = role

        if has_controls_ssot:
            ctrl_enum_props = dict(per_tag_enum_props.get(ctag, {}))
        else:
            ctrl_enum_props = dict(merged_global_props)

        ctrl = ControllerInfo(
            id=cid,
            name=cname,
            tag=ctag,
            roles_by_key=roles_by_key,
            roles_by_nominal=roles_by_nominal,
            enum_props=ctrl_enum_props,
        )
        by_name[cname] = ctrl
        by_tag[ctag] = ctrl

    if not by_name:
        raise ValueError(f"Parsed 0 controllers from {wire_table_path}")

    return WireTable(
        by_name=by_name,
        by_tag=by_tag,
        enum_props=merged_global_props,
        builtin_primitives=load_builtin_primitives(data_schema_path),
    )


# ---------------------------------------------------------------------------
# Lossless @fret(1) lexer
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class Token:
    kind: str  # IDENT, NUMBER, COLOR, STRING, RAW, FMT, PUNCT, WS, NL, COMMENT
    text: str
    start: int
    end: int

    @property
    def is_trivia(self) -> bool:
        return self.kind in ("WS", "NL", "COMMENT")


_MULTI_PUNCT = (
    "<=>?", "<=>", "=>", "->", "::", ":=", "...", "..", "?.", "??",
    "||", "&&", "==", "!=", "<=", ">>=", ">>", ">=",
)


def _scan_raw_string(src: str, start: int) -> int | None:
    """If `src[start:]` begins a raw string `r#*"..."#*`, return end offset."""
    if not src.startswith("r", start):
        return None
    i = start + 1
    n = len(src)
    while i < n and src[i] == "#":
        i += 1
    if i >= n or src[i] != '"':
        return None
    hashes = i - (start + 1)
    closing = '"' + ("#" * hashes)
    end_idx = src.find(closing, i + 1)
    if end_idx < 0:
        return n
    return end_idx + len(closing)


def _scan_cooked_string(src: str, start: int) -> int:
    i = start + 1
    n = len(src)
    while i < n:
        ch = src[i]
        if ch == "\\":
            i += 2
            continue
        if ch == '"':
            return i + 1
        if ch in "\r\n":
            return i
        i += 1
    return n


def _scan_block_comment(src: str, start: int) -> int:
    i = start + 2
    n = len(src)
    depth = 1
    while i < n and depth > 0:
        if src.startswith("/*", i):
            depth += 1
            i += 2
        elif src.startswith("*/", i):
            depth -= 1
            i += 2
        else:
            i += 1
    return i


def _scan_format_string(src: str, start: int) -> int:
    """Scan `f"..."` including nested `{ ... }` interpolations, strings, and comments."""
    i = start + 2
    n = len(src)
    while i < n:
        ch = src[i]
        if ch == "\\":
            i += 2
            continue
        if ch == '"':
            return i + 1
        if ch in "\r\n":
            return i
        if src.startswith("{{", i) or src.startswith("}}", i):
            i += 2
            continue
        if ch == "{":
            i = _scan_fmt_interp(src, i + 1)
            continue
        i += 1
    return n


def _scan_fmt_interp(src: str, start: int) -> int:
    i = start
    n = len(src)
    depth = 1
    while i < n and depth > 0:
        ch = src[i]
        if src.startswith("//", i):
            nl = src.find("\n", i)
            i = n if nl < 0 else nl + 1
        elif src.startswith("/*", i):
            i = _scan_block_comment(src, i)
        elif src.startswith('f"', i):
            i = _scan_format_string(src, i)
        elif ch == "r":
            raw_end = _scan_raw_string(src, i)
            if raw_end is not None:
                i = raw_end
            else:
                i += 1
        elif ch == '"':
            i = _scan_cooked_string(src, i)
        elif ch == "{":
            depth += 1
            i += 1
        elif ch == "}":
            depth -= 1
            i += 1
        else:
            i += 1
    return i


def _extract_fmt_interpolations(fmt_text: str) -> list[str]:
    """Return all top-level `{ ... }` interpolation sub-expressions inside an `f"..."` literal."""
    if not (fmt_text.startswith('f"') and len(fmt_text) >= 2):
        return []
    end_limit = len(fmt_text) - 1 if fmt_text.endswith('"') else len(fmt_text)
    i = 2
    exprs: list[str] = []
    while i < end_limit:
        ch = fmt_text[i]
        if ch == "\\":
            i += 2
            continue
        if fmt_text.startswith("{{", i) or fmt_text.startswith("}}", i):
            i += 2
            continue
        if ch == "{":
            close = _scan_fmt_interp(fmt_text, i + 1)
            expr_end = close - 1 if close > i + 1 and fmt_text[close - 1] == "}" else close
            exprs.append(fmt_text[i + 1:expr_end])
            i = close
            continue
        i += 1
    return exprs


def lex_fret(src: str) -> list[Token]:
    """Tokenize a `@fret(1)` module losslessly (every char covered in order)."""
    tokens: list[Token] = []
    i = 0
    n = len(src)
    while i < n:
        ch = src[i]
        if ch in " \t":
            j = i + 1
            while j < n and src[j] in " \t":
                j += 1
            tokens.append(Token("WS", src[i:j], i, j))
            i = j
            continue
        if ch == "\r":
            j = i + 2 if i + 1 < n and src[i + 1] == "\n" else i + 1
            tokens.append(Token("NL", src[i:j], i, j))
            i = j
            continue
        if ch == "\n":
            tokens.append(Token("NL", "\n", i, i + 1))
            i += 1
            continue
        if ch == "/" and i + 1 < n:
            nxt = src[i + 1]
            if nxt == "/":
                j = i + 2
                while j < n and src[j] not in "\r\n":
                    j += 1
                tokens.append(Token("COMMENT", src[i:j], i, j))
                i = j
                continue
            if nxt == "*":
                j = _scan_block_comment(src, i)
                tokens.append(Token("COMMENT", src[i:j], i, j))
                i = j
                continue
        if ch == "f" and i + 1 < n and src[i + 1] == '"':
            j = _scan_format_string(src, i)
            tokens.append(Token("FMT", src[i:j], i, j))
            i = j
            continue
        if ch == "r":
            raw_end = _scan_raw_string(src, i)
            if raw_end is not None:
                tokens.append(Token("RAW", src[i:raw_end], i, raw_end))
                i = raw_end
                continue
        if ch == '"':
            j = _scan_cooked_string(src, i)
            tokens.append(Token("STRING", src[i:j], i, j))
            i = j
            continue
        if ch == "#":
            j = i + 1
            while j < n and (src[j].isalnum() or src[j] == "_"):
                j += 1
            tokens.append(Token("COLOR", src[i:j], i, j))
            i = j
            continue
        if ch.isalpha() or ch == "_":
            j = i + 1
            while j < n and (src[j].isalnum() or src[j] == "_"):
                j += 1
            tokens.append(Token("IDENT", src[i:j], i, j))
            i = j
            continue
        if ch.isdigit():
            j = i + 1
            while j < n and (src[j].isdigit() or (src[j] == "_" and j + 1 < n and src[j + 1].isdigit())):
                j += 1
            if j + 1 < n and src[j] == "." and src[j + 1].isdigit():
                j += 2
                while j < n and (src[j].isdigit() or (src[j] == "_" and j + 1 < n and src[j + 1].isdigit())):
                    j += 1
            if j < n and src[j] == "%":
                j += 1
            else:
                while j < n and (src[j].isalnum() or src[j] == "_"):
                    j += 1
            tokens.append(Token("NUMBER", src[i:j], i, j))
            i = j
            continue
        matched = False
        for sym in _MULTI_PUNCT:
            if src.startswith(sym, i):
                j = i + len(sym)
                tokens.append(Token("PUNCT", sym, i, j))
                i = j
                matched = True
                break
        if matched:
            continue
        tokens.append(Token("PUNCT", ch, i, i + 1))
        i += 1
    return tokens


def _decode_simple_string(tok: Token) -> str | None:
    """Decode a plain ASCII/UTF-8 cooked string literal with no escapes."""
    if tok.kind != "STRING" or len(tok.text) < 2 or not (tok.text.startswith('"') and tok.text.endswith('"')):
        return None
    body = tok.text[1:-1]
    if "\\" in body:
        return None
    return body


def _build_bracket_pairs(code_tokens: Sequence[Token]) -> dict[int, int]:
    """Map opening bracket indices in `code_tokens` to matching closing indices."""
    pairs: dict[int, int] = {}
    stack: list[tuple[str, int]] = []
    match_for = {")": "(", "]": "[", "}": "{"}
    for idx, tok in enumerate(code_tokens):
        if tok.kind != "PUNCT":
            continue
        if tok.text in ("(", "[", "{"):
            stack.append((tok.text, idx))
        elif tok.text in match_for:
            want = match_for[tok.text]
            for pos in range(len(stack) - 1, -1, -1):
                if stack[pos][0] == want:
                    _, open_idx = stack[pos]
                    del stack[pos:]
                    pairs[open_idx] = idx
                    break
    return pairs


def _has_comment_in_range(all_tokens: Sequence[Token], start: int, end: int) -> bool:
    for tok in all_tokens:
        if tok.start >= end:
            break
        if tok.kind == "COMMENT" and tok.end > start and tok.start < end:
            return True
    return False


def _has_newline_between(src: str, left: Token, right: Token) -> bool:
    between = src[left.end:right.start]
    return "\n" in between or "\r" in between


def _line_number(src: str, offset: int) -> int:
    return src.count("\n", 0, offset) + 1


# ---------------------------------------------------------------------------
# Edit & result models
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class TextEdit:
    start: int
    end: int
    replacement: str
    category: str


@dataclass(frozen=True)
class ManualItem:
    line: int
    category: str
    message: str


@dataclass
class MigrationResult:
    source: str
    migrated: str
    counts: Counter[str] = field(default_factory=Counter)
    manual_items: list[ManualItem] = field(default_factory=list)

    @property
    def changed(self) -> bool:
        return self.migrated != self.source


def _apply_edits(src: str, edits: Sequence[TextEdit]) -> tuple[str, Counter[str]]:
    """Apply non-overlapping text edits in deterministic offset order."""
    if not edits:
        return src, Counter()
    ordered = sorted(edits, key=lambda e: (e.start, e.end))
    for prev, curr in zip(ordered, ordered[1:]):
        if prev.end > curr.start:
            raise ValueError(
                f"Overlapping codemod edits: ({prev.start}, {prev.end}, {prev.category}) "
                f"vs ({curr.start}, {curr.end}, {curr.category})"
            )
    parts: list[str] = []
    counts: Counter[str] = Counter()
    cursor = 0
    for edit in ordered:
        parts.append(src[cursor:edit.start])
        parts.append(edit.replacement)
        cursor = edit.end
        counts[edit.category] += 1
    parts.append(src[cursor:])
    return "".join(parts), counts


# ---------------------------------------------------------------------------
# Component & retained-node structural scanners
# ---------------------------------------------------------------------------

@dataclass
class ComponentSpan:
    name: str
    params_open: int
    params_close: int
    wraps_segments: list[str]
    body_open: int
    body_close: int


@dataclass(frozen=True)
class PartSpecInfo:
    as_idx: int
    end_idx: int  # exclusive in `code` (including optional @deprecated suffix)
    exported: bool
    role: str
    role_tok: Token
    inner: str | None
    has_skin: bool
    has_deprecated: bool


@dataclass
class RetainedNode:
    start_idx: int
    path_segments: tuple[str, ...]
    is_qualified: bool
    node_depth: int
    lparen: int | None
    rparen: int | None
    existing_wires: list[tuple[str, str]] = field(default_factory=list)
    part_specs: list[PartSpecInfo] = field(default_factory=list)


def _skip_angle_list(code: Sequence[Token], idx: int, limit: int | None = None) -> int:
    end = len(code) if limit is None else limit
    if idx >= end or not (code[idx].kind == "PUNCT" and code[idx].text == "<"):
        return idx
    depth = 0
    scan = idx
    while scan < end:
        t = code[scan]
        if t.kind == "PUNCT":
            if t.text == "<":
                depth += 1
            elif t.text == ">":
                depth -= 1
                if depth == 0:
                    return scan + 1
            elif t.text == ">>":
                depth -= 2
                if depth <= 0:
                    return scan + 1
        scan += 1
    return idx


def _parse_qualified_path(code: Sequence[Token], idx: int, limit: int | None = None) -> tuple[list[str], int]:
    end = len(code) if limit is None else limit
    if idx >= end or code[idx].kind != "IDENT":
        return [], idx
    segs = [code[idx].text]
    idx += 1
    while (
        idx + 1 < end
        and code[idx].kind == "PUNCT"
        and code[idx].text == "::"
        and code[idx + 1].kind == "IDENT"
    ):
        segs.append(code[idx + 1].text)
        idx += 2
    return segs, idx


def _find_components(code: Sequence[Token], pairs: dict[int, int]) -> list[ComponentSpan]:
    """Find all top-level `component` declarations."""
    components: list[ComponentSpan] = []
    i = 0
    n = len(code)
    brace_depth = 0
    while i < n:
        tok = code[i]
        if tok.kind == "PUNCT" and tok.text == "{":
            brace_depth += 1
            i += 1
            continue
        if tok.kind == "PUNCT" and tok.text == "}":
            brace_depth = max(0, brace_depth - 1)
            i += 1
            continue
        if brace_depth == 0 and tok.kind == "IDENT" and tok.text == "component":
            if i + 1 < n and code[i + 1].kind == "IDENT":
                comp_name = code[i + 1].text
                j = _skip_angle_list(code, i + 2)
                if j < n and code[j].kind == "PUNCT" and code[j].text == "(" and j in pairs:
                    p_open = j
                    p_close = pairs[j]
                    k = p_close + 1
                    wraps_segs: list[str] = []
                    if k < n and code[k].kind == "IDENT" and code[k].text == "wraps":
                        wraps_segs, k = _parse_qualified_path(code, k + 1)
                    while k < n and not (code[k].kind == "PUNCT" and code[k].text == "{"):
                        if code[k].kind == "PUNCT" and code[k].text in ("(", "[", "{"):
                            k = pairs.get(k, k) + 1
                        else:
                            k += 1
                    if k < n and code[k].kind == "PUNCT" and code[k].text == "{" and k in pairs:
                        b_open = k
                        b_close = pairs[k]
                        components.append(
                            ComponentSpan(
                                name=comp_name,
                                params_open=p_open,
                                params_close=p_close,
                                wraps_segments=wraps_segs,
                                body_open=b_open,
                                body_close=b_close,
                            )
                        )
                        i = b_close + 1
                        continue
        i += 1
    return components


# ---------------------------------------------------------------------------
# Context-aware comma splitters (P1-1: never confuse `<` comparison with generics)
# ---------------------------------------------------------------------------

def _is_explicit_generic_open(code: Sequence[Token], idx: int, start: int) -> bool:
    """True if `<` at `idx` opens explicit turbofish `::<...>` or root spread `...root<...>`."""
    if idx <= start or code[idx].kind != "PUNCT" or code[idx].text != "<":
        return False
    prev = code[idx - 1]
    if prev.kind == "PUNCT" and prev.text == "::":
        return True
    if (
        prev.kind == "IDENT"
        and idx - 2 >= start
        and code[idx - 2].kind == "PUNCT"
        and code[idx - 2].text == "..."
    ):
        return True
    return False


def _split_expr_commas(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
) -> list[tuple[int, int]]:
    """Split expression/argument/match-arm ranges `[start, end)` by top-level commas.

    Only skips `<...>` for explicit turbofish (`::<...>`) or root capability spreads
    (`...root<...>`), so comparison `<` never eats subsequent commas or arguments.
    """
    items: list[tuple[int, int]] = []
    item_start = start
    i = start
    while i < end:
        tok = code[i]
        if tok.kind == "PUNCT":
            if tok.text in ("(", "[", "{") and i in pairs and pairs[i] < end:
                i = pairs[i] + 1
                continue
            if tok.text == "<" and _is_explicit_generic_open(code, i, item_start):
                nxt = _skip_angle_list(code, i, end)
                if nxt > i:
                    i = nxt
                    continue
            if tok.text == ",":
                if item_start < i:
                    items.append((item_start, i))
                item_start = i + 1
        i += 1
    if item_start < end:
        items.append((item_start, end))
    return items


def _split_param_commas(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
) -> list[tuple[int, int]]:
    """Split component parameter lists by top-level commas.

    Tracks generic `<...>` depth ONLY inside type annotations (after top-level `:`
    and before top-level `=`/`@`) and explicit turbofish `::<...>` in default expressions.
    """
    items: list[tuple[int, int]] = []
    item_start = start
    in_type_annotation = False
    angle_depth = 0
    i = start
    while i < end:
        tok = code[i]
        if tok.kind == "PUNCT":
            if tok.text in ("(", "[", "{") and i in pairs and pairs[i] < end:
                i = pairs[i] + 1
                continue
            if in_type_annotation:
                if tok.text == "<":
                    angle_depth += 1
                elif tok.text == ">" and angle_depth > 0:
                    angle_depth -= 1
                elif tok.text == ">>" and angle_depth > 0:
                    angle_depth = max(0, angle_depth - 2)
                elif angle_depth == 0 and tok.text in ("=", "@"):
                    in_type_annotation = False
                elif angle_depth == 0 and tok.text == ",":
                    if item_start < i:
                        items.append((item_start, i))
                    item_start = i + 1
                    in_type_annotation = False
            else:
                if tok.text == "<" and _is_explicit_generic_open(code, i, item_start):
                    nxt = _skip_angle_list(code, i, end)
                    if nxt > i:
                        i = nxt
                        continue
                elif tok.text == ":" and i > item_start:
                    # First top-level `:` enters the parameter's type annotation.
                    if not any(
                        code[k].kind == "PUNCT" and code[k].text == "="
                        for k in range(item_start, i)
                    ):
                        in_type_annotation = True
                elif tok.text == ",":
                    if item_start < i:
                        items.append((item_start, i))
                    item_start = i + 1
                    in_type_annotation = False
                    angle_depth = 0
        i += 1
    if item_start < end:
        items.append((item_start, end))
    return items


# ---------------------------------------------------------------------------
# Rule 1: `inout` parameter ownership migration (P1-1, P1-2, P1-3, P2-1)
# ---------------------------------------------------------------------------

def _split_top_level_coalesce(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
) -> list[tuple[int, int]]:
    """Split `[start, end)` on top-level `??` outside `()`, `[]`, `{}`."""
    branches: list[tuple[int, int]] = []
    b_start = start
    i = start
    while i < end:
        t = code[i]
        if t.kind == "PUNCT":
            if t.text in ("(", "[", "{") and i in pairs and pairs[i] < end:
                i = pairs[i] + 1
                continue
            if t.text == "??":
                if b_start < i:
                    branches.append((b_start, i))
                b_start = i + 1
        i += 1
    if b_start < end:
        branches.append((b_start, end))
    return branches


def _channel_target_root_indices(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
) -> list[int]:
    """Return token indices of every local root binding in a `ChannelTarget` (`a ?? b.x ?? c[i]`)."""
    roots: list[int] = []
    for b_start, b_end in _split_top_level_coalesce(code, pairs, start, end):
        lo, hi = b_start, b_end
        while (
            lo < hi
            and code[lo].kind == "PUNCT"
            and code[lo].text == "("
            and pairs.get(lo) == hi - 1
        ):
            lo += 1
            hi -= 1
        if lo < hi and code[lo].kind == "IDENT":
            # Qualified paths like `mod::target` are not local component parameters.
            if lo + 1 < hi and code[lo + 1].kind == "PUNCT" and code[lo + 1].text == "::":
                continue
            roots.append(lo)
    return roots


def _extract_write_intent_target_roots(
    code: Sequence[Token],
    pairs: dict[int, int],
    lparen: int,
    rparen: int,
) -> set[str]:
    """Extract all local binding names targeted by `emit write_intent(<target>, <val>)`."""
    args = _split_expr_commas(code, pairs, lparen + 1, rparen)
    if not args:
        return set()
    a_start, a_end = args[0]
    if (
        a_end - a_start >= 3
        and code[a_start].kind == "IDENT"
        and code[a_start].text == "target"
        and code[a_start + 1].kind == "PUNCT"
        and code[a_start + 1].text == ":"
    ):
        a_start += 2
    return {code[idx].text for idx in _channel_target_root_indices(code, pairs, a_start, a_end)}


def _body_mutates_binding(
    code: Sequence[Token],
    pairs: dict[int, int],
    body_open: int,
    body_close: int,
    name: str,
) -> bool:
    """Return True if component body executes `set <name>... =` or `emit write_intent(... <name> ..., ...)`."""
    i = body_open + 1
    while i < body_close:
        tok = code[i]
        if tok.kind == "IDENT" and tok.text == "set":
            prev = code[i - 1] if i > body_open + 1 else None
            if prev is None or not (prev.kind == "PUNCT" and prev.text in (".", "?.", "::")):
                if i + 1 < body_close and code[i + 1].kind == "IDENT" and code[i + 1].text == name:
                    if not (i + 2 < body_close and code[i + 2].kind == "PUNCT" and code[i + 2].text in (":", "::")):
                        return True
        elif tok.kind == "IDENT" and tok.text == "write_intent":
            if (
                i > body_open + 1
                and code[i - 1].kind == "IDENT"
                and code[i - 1].text == "emit"
                and i + 1 < body_close
                and code[i + 1].kind == "PUNCT"
                and code[i + 1].text == "("
                and (i + 1) in pairs
            ):
                p_close = pairs[i + 1]
                if name in _extract_write_intent_target_roots(code, pairs, i + 1, p_close):
                    return True
        i += 1
    return False


def _scan_relay_rhs_end(code: Sequence[Token], pairs: dict[int, int], start: int, limit: int) -> int:
    """Scan the RHS expression of `<=>? <rhs>` or `<=> <rhs>` up to its delimiter."""
    i = start
    while i < limit:
        t = code[i]
        if t.kind == "PUNCT":
            if t.text in ("(", "[", "{") and i in pairs and pairs[i] < limit:
                i = pairs[i] + 1
                continue
            if t.text in (",", ")", "]", "}", ";"):
                return i
        i += 1
    return limit


def _body_relays_binding(
    code: Sequence[Token],
    pairs: dict[int, int],
    body_open: int,
    body_close: int,
    name: str,
) -> bool:
    """Return True if `<name>` is relayed via `<=>?` or `<=>` (including `a ?? b` chains)."""
    i = body_open + 1
    while i + 1 < body_close:
        if code[i].kind == "PUNCT" and code[i].text in ("<=>?", "<=>"):
            rhs_end = _scan_relay_rhs_end(code, pairs, i + 1, body_close)
            roots = _channel_target_root_indices(code, pairs, i + 1, rhs_end)
            if any(code[idx].text == name for idx in roots):
                return True
        i += 1
    return False


def _body_uses_optional_channel_ops(
    code: Sequence[Token],
    pairs: dict[int, int],
    body_open: int,
    body_close: int,
    name: str,
) -> bool:
    """Return True if body uses `<=>?` or `is_provided(<name>)` on `<name>`."""
    i = body_open + 1
    while i < body_close:
        tok = code[i]
        if tok.kind == "PUNCT" and tok.text == "<=>?":
            rhs_end = _scan_relay_rhs_end(code, pairs, i + 1, body_close)
            roots = _channel_target_root_indices(code, pairs, i + 1, rhs_end)
            if any(code[idx].text == name for idx in roots):
                return True
        elif (
            tok.kind == "IDENT"
            and tok.text == "is_provided"
            and i + 3 < body_close
            and code[i + 1].kind == "PUNCT"
            and code[i + 1].text == "("
            and code[i + 2].kind == "IDENT"
            and code[i + 2].text == name
            and code[i + 3].kind == "PUNCT"
            and code[i + 3].text == ")"
        ):
            return True
        i += 1
    return False


def _cond_positively_guards(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
    name: str,
) -> bool:
    """Return True if condition `[start, end)` unconditionally implies `is_provided(name)`."""
    if start >= end:
        return False
    # Unwrap outer parentheses `(cond)`.
    while (
        code[start].kind == "PUNCT"
        and code[start].text == "("
        and pairs.get(start) == end - 1
    ):
        start += 1
        end -= 1
        if start >= end:
            return False

    # Split top-level `||`: if there's any top-level `||`, we cannot guarantee `is_provided(name)`.
    conjuncts: list[tuple[int, int]] = []
    c_start = start
    i = start
    while i < end:
        t = code[i]
        if t.kind == "PUNCT":
            if t.text in ("(", "[", "{") and i in pairs and pairs[i] < end:
                i = pairs[i] + 1
                continue
            if t.text == "||":
                return False
            if t.text == "&&":
                conjuncts.append((c_start, i))
                c_start = i + 1
        i += 1
    conjuncts.append((c_start, end))

    for lo, hi in conjuncts:
        while (
            lo < hi
            and code[lo].kind == "PUNCT"
            and code[lo].text == "("
            and pairs.get(lo) == hi - 1
        ):
            lo += 1
            hi -= 1
        if (
            hi - lo == 4
            and code[lo].kind == "IDENT"
            and code[lo].text == "is_provided"
            and code[lo + 1].kind == "PUNCT"
            and code[lo + 1].text == "("
            and code[lo + 2].kind == "IDENT"
            and code[lo + 2].text == name
            and code[lo + 3].kind == "PUNCT"
            and code[lo + 3].text == ")"
        ):
            return True
    return False


def _collect_guarded_spans_and_allowed(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
    name: str,
) -> tuple[list[tuple[int, int]], set[int]]:
    """Find positive `is_provided(name)` guarded spans and allowed direct relay/presence indices."""
    guarded: list[tuple[int, int]] = []
    allowed: set[int] = set()

    i = start
    while i < end:
        tok = code[i]

        # 1. `is_provided(name)` argument itself is always allowed (and check `&&` short-circuit).
        if (
            tok.kind == "IDENT"
            and tok.text == "is_provided"
            and i + 3 < end
            and code[i + 1].kind == "PUNCT"
            and code[i + 1].text == "("
            and code[i + 2].kind == "IDENT"
            and code[i + 2].text == name
            and code[i + 3].kind == "PUNCT"
            and code[i + 3].text == ")"
        ):
            allowed.add(i + 2)
            # Check positive `is_provided(name) && <rhs>` (not negated `!is_provided(name)`).
            is_negated = i > start and code[i - 1].kind == "PUNCT" and code[i - 1].text == "!"
            if not is_negated and i + 4 < end and code[i + 4].kind == "PUNCT" and code[i + 4].text == "&&":
                rhs_start = i + 5
                k = rhs_start
                while k < end:
                    t = code[k]
                    if t.kind == "PUNCT":
                        if t.text in ("(", "[", "{") and k in pairs and pairs[k] < end:
                            k = pairs[k] + 1
                            continue
                        if t.text in ("||", ",", ")", "]", "}", ";", "?", ":", "{"):
                            break
                    k += 1
                if rhs_start < k:
                    guarded.append((rhs_start, k))

        # 2. Optional relay `<=>? <target>`: only direct ChannelTarget branch roots are allowed.
        if tok.kind == "PUNCT" and tok.text == "<=>?":
            rhs_end = _scan_relay_rhs_end(code, pairs, i + 1, end)
            for b_start, b_end in _split_top_level_coalesce(code, pairs, i + 1, rhs_end):
                lo, hi = b_start, b_end
                while (
                    lo < hi
                    and code[lo].kind == "PUNCT"
                    and code[lo].text == "("
                    and pairs.get(lo) == hi - 1
                ):
                    lo += 1
                    hi -= 1
                # Pure relay branch `<name>` (not `<name>.field` or `<name>[i]`).
                if hi - lo == 1 and code[lo].kind == "IDENT" and code[lo].text == name:
                    allowed.add(lo)

        # 3. `if <cond> { <then_block> }` or `when <cond> { <when_block> }`
        if tok.kind == "IDENT" and tok.text in ("if", "when"):
            k = i + 1
            while k < end:
                t = code[k]
                if t.kind == "PUNCT":
                    if t.text in ("(", "[") and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        continue
                    if t.text == "{" and k in pairs and pairs[k] < end:
                        if _cond_positively_guards(code, pairs, i + 1, k, name):
                            guarded.append((k + 1, pairs[k]))
                        break
                    if t.text in (";", "}"):
                        break
                k += 1

        # 4. Ternary `<cond> ? <then_expr> : <else_expr>`
        if tok.kind == "PUNCT" and tok.text == "?":
            # Scan backward to start of enclosing boolean expression for `<cond>`.
            cond_start = i
            k = i - 1
            while k >= start:
                t = code[k]
                if t.kind == "PUNCT":
                    if t.text in (")", "]", "}"):
                        # Jump back to matching opener.
                        opener = None
                        for o, c in pairs.items():
                            if c == k:
                                opener = o
                                break
                        if opener is not None and opener >= start:
                            k = opener - 1
                            continue
                        break
                    if t.text in ("(", "[", "{", ",", ":", ";", "=", "=>", "<=>", "<=>?", ":=", "?"):
                        break
                elif t.kind == "IDENT" and t.text in ("return", "let", "if", "when", "match", "in"):
                    break
                k -= 1
            cond_start = k + 1
            if _cond_positively_guards(code, pairs, cond_start, i, name):
                # Find matching `:` of this ternary.
                t_depth = 0
                c_idx = None
                m = i + 1
                while m < end:
                    t = code[m]
                    if t.kind == "PUNCT":
                        if t.text in ("(", "[", "{") and m in pairs and pairs[m] < end:
                            m = pairs[m] + 1
                            continue
                        if t.text == "?":
                            t_depth += 1
                        elif t.text == ":":
                            if t_depth == 0:
                                c_idx = m
                                break
                            t_depth -= 1
                        elif t.text in (")", "]", "}", ",", ";"):
                            break
                    m += 1
                if c_idx is not None and i + 1 < c_idx:
                    guarded.append((i + 1, c_idx))

        i += 1
    return guarded, allowed


def _is_non_value_ident_occurrence(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
    idx: int,
) -> bool:
    """True when `code[idx]` is syntactically a key/member/declaration name rather than a value read."""
    prev = code[idx - 1] if idx > start else None
    nxt = code[idx + 1] if idx + 1 < end else None

    # Member access, qualified tail, enum dot-member, handle `&x`, token query `$x`.
    if prev is not None and prev.kind == "PUNCT" and prev.text in (".", "?.", "::", "&", "$"):
        return True

    # Declaration heads (`event x`, `slot x`, `fill x`, `on x`, `part x`, `state_scope x`, `as x`, `export x`).
    if prev is not None and prev.kind == "IDENT" and prev.text in (
        "event", "slot", "fill", "on", "part", "state_scope", "as", "export",
        "state", "computed", "out", "let", "for",
    ):
        return True

    # Qualified prefix `x::Y` (namespace/module/enum name, not local param `x`).
    if nxt is not None and nxt.kind == "PUNCT" and nxt.text == "::":
        return True

    # Binding / argument / record / slot key (`x: ...`, `x <=>? ...`, `x <=> ...`, `x := ...`).
    if nxt is not None and nxt.kind == "PUNCT" and nxt.text in ("<=>?", "<=>", ":="):
        return True

    if nxt is not None and nxt.kind == "PUNCT" and nxt.text == ":":
        # Distinguish `key: value` from ternary `cond ? x : fallback`!
        # Walk back within the current expression/delimiter scope: if an unmatched `?` precedes `idx`,
        # this `:` belongs to a ternary expression, so `x` IS a value read!
        t_depth = 0
        k = idx - 1
        while k >= start:
            t = code[k]
            if t.kind == "PUNCT":
                if t.text in (")", "]", "}"):
                    opener = None
                    for o, c in pairs.items():
                        if c == k:
                            opener = o
                            break
                    if opener is not None and opener >= start:
                        k = opener - 1
                        continue
                    break
                if t.text in ("(", "[", "{", ",", ";", "=", "=>"):
                    break
                if t.text == ":":
                    t_depth += 1
                elif t.text == "?":
                    if t_depth == 0:
                        return False  # Inside ternary then-branch -> value read!
                    t_depth -= 1
            k -= 1
        # Confirm `prev` is NOT an expression operator (like `+`, `==`, `&&`, `||`, `??`, `!`).
        if prev is not None and prev.kind == "PUNCT" and prev.text not in ("(", "{", ",", ";"):
            return False
        if prev is not None and prev.kind == "IDENT" and prev.text in ("return", "if", "when", "match", "in"):
            return False
        return True

    return False


def _slice_has_unguarded_read(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
    name: str,
) -> bool:
    """Return True if `[start, end)` contains any unguarded read of `name` (including inside `FMT`)."""
    guarded, allowed = _collect_guarded_spans_and_allowed(code, pairs, start, end, name)

    def in_guarded(pos: int) -> bool:
        return any(lo <= pos < hi for lo, hi in guarded)

    for i in range(start, end):
        if in_guarded(i):
            continue
        tok = code[i]
        if tok.kind == "FMT":
            for interp in _extract_fmt_interpolations(tok.text):
                sub_tokens = [t for t in lex_fret(interp) if not t.is_trivia]
                if not sub_tokens:
                    continue
                sub_pairs = _build_bracket_pairs(sub_tokens)
                if _slice_has_unguarded_read(sub_tokens, sub_pairs, 0, len(sub_tokens), name):
                    return True
        elif tok.kind == "IDENT" and tok.text == name:
            if i in allowed:
                continue
            if _is_non_value_ident_occurrence(code, pairs, start, end, i):
                continue
            return True
    return False


def _param_is_pure_optional_relay(
    code: Sequence[Token],
    pairs: dict[int, int],
    comp: ComponentSpan,
    param_name: str,
    self_param_span: tuple[int, int],
) -> bool:
    """True iff nullable `inout <name>: T? = null` has zero unguarded reads (safe for `inout?`)."""
    # 1. Check other parameter default expressions for unguarded reads of `param_name`.
    for other_start, other_end in _split_param_commas(code, pairs, comp.params_open + 1, comp.params_close):
        if (other_start, other_end) == self_param_span:
            continue
        # Find top-level `=` in this other parameter.
        eq_idx = _find_param_default_eq(code, pairs, other_start, other_end)[0]
        if eq_idx is not None and eq_idx + 1 < other_end:
            if _slice_has_unguarded_read(code, pairs, eq_idx + 1, other_end, param_name):
                return False

    # 2. Check the entire component body (including format-string interpolations and slot/prop args).
    return not _slice_has_unguarded_read(code, pairs, comp.body_open + 1, comp.body_close, param_name)


def _find_param_default_eq(
    code: Sequence[Token],
    pairs: dict[int, int],
    p_start: int,
    p_end: int,
) -> tuple[int | None, int]:
    """Return `(eq_idx, suffix_idx)` for a parameter slice `[p_start, p_end)` without treating `<` in defaults as generics."""
    colon_idx: int | None = None
    for k in range(p_start, p_end):
        if code[k].kind == "PUNCT" and code[k].text == ":":
            colon_idx = k
            break
    if colon_idx is None:
        return None, p_end

    eq_idx: int | None = None
    suffix_idx = p_end
    angle_depth = 0
    scan = colon_idx + 1
    while scan < p_end:
        t = code[scan]
        if t.kind == "PUNCT":
            if t.text in ("(", "[", "{") and scan in pairs and pairs[scan] < p_end:
                scan = pairs[scan] + 1
                continue
            if eq_idx is None:
                # Inside type annotation: track generic angle brackets `<...>`.
                if t.text == "<":
                    angle_depth += 1
                elif t.text == ">" and angle_depth > 0:
                    angle_depth -= 1
                elif t.text == ">>" and angle_depth > 0:
                    angle_depth = max(0, angle_depth - 2)
                elif angle_depth == 0 and t.text == "=":
                    eq_idx = scan
                elif angle_depth == 0 and t.text == "@":
                    suffix_idx = scan
                    break
            else:
                # Inside default value expression: NEVER treat `<` comparison as generic angle bracket!
                if t.text == "<" and _is_explicit_generic_open(code, scan, eq_idx + 1):
                    nxt = _skip_angle_list(code, scan, p_end)
                    if nxt > scan:
                        scan = nxt
                        continue
                elif t.text == "@":
                    suffix_idx = scan
                    break
        scan += 1
    return eq_idx, suffix_idx


def _migrate_component_params(
    src: str,
    all_tokens: Sequence[Token],
    code: Sequence[Token],
    pairs: dict[int, int],
    comp: ComponentSpan,
    wire_table: WireTable,
    edits: list[TextEdit],
    manual: list[ManualItem],
) -> None:
    is_wrapped_controller = (
        len(comp.wraps_segments) == 2
        and comp.wraps_segments[0] == "headless"
        and comp.wraps_segments[1] in wire_table.by_name
    )
    for p_start, p_end in _split_param_commas(code, pairs, comp.params_open + 1, comp.params_close):
        if p_start >= p_end:
            continue
        first = code[p_start]
        if first.kind == "PUNCT" and first.text == "...":
            continue

        # Detect legacy `String`-typed headless enum parameters for manual reporting.
        if first.kind == "IDENT" and first.text != "inout":
            if (
                first.text in wire_table.enum_props
                and p_start + 2 < p_end
                and code[p_start + 1].kind == "PUNCT"
                and code[p_start + 1].text == ":"
                and code[p_start + 2].kind == "IDENT"
                and code[p_start + 2].text == "String"
            ):
                manual.append(
                    ManualItem(
                        line=_line_number(src, first.start),
                        category="string-enum-param",
                        message=(
                            f"component `{comp.name}` declares `{first.text}: String` — "
                            "consider typing it with a Prelude enum or nominal enum"
                        ),
                    )
                )
            continue

        if not (first.kind == "IDENT" and first.text == "inout"):
            continue
        # Parameter literally named `inout: Type`.
        if p_start + 1 < p_end and code[p_start + 1].kind == "PUNCT" and code[p_start + 1].text == ":":
            continue
        # Already `inout!` or `inout?`.
        if p_start + 1 < p_end and code[p_start + 1].kind == "PUNCT" and code[p_start + 1].text in ("!", "?"):
            continue
        if p_start + 1 >= p_end or code[p_start + 1].kind != "IDENT":
            continue
        param_name = code[p_start + 1].text

        colon_idx = p_start + 2
        if colon_idx >= p_end or not (code[colon_idx].kind == "PUNCT" and code[colon_idx].text == ":"):
            continue

        eq_idx, suffix_idx = _find_param_default_eq(code, pairs, p_start, p_end)

        if eq_idx is None:
            # Bare `inout x: T?` with no default (P2-1): warn if body uses `<=>?` or `is_provided`.
            type_end = suffix_idx - 1
            is_nullable_type = (
                type_end > colon_idx
                and code[type_end].kind == "PUNCT"
                and code[type_end].text == "?"
            )
            if is_nullable_type and _body_uses_optional_channel_ops(
                code, pairs, comp.body_open, comp.body_close, param_name
            ):
                manual.append(
                    ManualItem(
                        line=_line_number(src, first.start),
                        category="inout-nullable-relay-check",
                        message=(
                            f"component `{comp.name}` declares bare nullable `inout {param_name}` "
                            "while using `<=>?` or `is_provided(...)` — verify whether it should "
                            f"migrate to `inout? {param_name}` (optional relay)"
                        ),
                    )
                )
            continue

        type_end = eq_idx - 1
        if type_end <= colon_idx:
            continue
        is_nullable_type = code[type_end].kind == "PUNCT" and code[type_end].text == "?"

        expr_start = eq_idx + 1
        expr_end = suffix_idx
        if expr_start >= expr_end:
            continue

        # Already migrated `= state(...)`?
        if (
            code[expr_start].kind == "IDENT"
            and code[expr_start].text == "state"
            and expr_start + 1 < expr_end
            and code[expr_start + 1].kind == "PUNCT"
            and code[expr_start + 1].text == "("
            and pairs.get(expr_start + 1) == expr_end - 1
        ):
            continue

        is_null_default = (
            expr_end - expr_start == 1
            and code[expr_start].kind == "IDENT"
            and code[expr_start].text == "null"
        )
        mutated = _body_mutates_binding(code, pairs, comp.body_open, comp.body_close, param_name)

        if is_nullable_type and is_null_default and not mutated:
            pure_relay = _param_is_pure_optional_relay(
                code, pairs, comp, param_name, (p_start, p_end)
            )
            if pure_relay:
                if _has_comment_in_range(all_tokens, code[type_end].end, code[expr_end - 1].end):
                    manual.append(
                        ManualItem(
                            line=_line_number(src, first.start),
                            category="inout-relay-comment",
                            message=(
                                f"component `{comp.name}` param `{param_name}` has comment inside "
                                "`= null`; migrate to `inout?` manually"
                            ),
                        )
                    )
                    continue
                edits.append(TextEdit(first.start, first.end, "inout?", "inout-relay"))
                edits.append(TextEdit(code[type_end].end, code[expr_end - 1].end, "", "inout-relay-strip-null"))
            else:
                # P1-3: Preserve local backing state (`= state(null)`) when unguarded reads exist (avoids E415).
                expr_text = src[code[expr_start].start:code[expr_end - 1].end]
                edits.append(
                    TextEdit(
                        code[expr_start].start,
                        code[expr_end - 1].end,
                        f"state({expr_text})",
                        "inout-state",
                    )
                )
                manual.append(
                    ManualItem(
                        line=_line_number(src, first.start),
                        category="inout-nullable-unguarded-read",
                        message=(
                            f"component `{comp.name}` reads `inout {param_name}` outside "
                            "`<=>?` / `is_provided(...)`; preserved `= state(null)` backing "
                            "to avoid E415 (guard reads with `is_provided(...)` if `inout?` is intended)"
                        ),
                    )
                )
        else:
            expr_text = src[code[expr_start].start:code[expr_end - 1].end]
            edits.append(
                TextEdit(
                    code[expr_start].start,
                    code[expr_end - 1].end,
                    f"state({expr_text})",
                    "inout-state",
                )
            )
            if is_wrapped_controller and not mutated and _body_relays_binding(
                code, pairs, comp.body_open, comp.body_close, param_name
            ):
                manual.append(
                    ManualItem(
                        line=_line_number(src, first.start),
                        category="inout-default-shadow-check",
                        message=(
                            f"component `{comp.name}` wraps `headless::{comp.wraps_segments[1]}` "
                            f"and rewrote `inout {param_name} = {expr_text}` to `= state(...)` "
                            "while relaying via `<=>?`; verify whether `inout?` is preferred "
                            "to avoid shadowing headless defaults (ADR-0029 T1)"
                        ),
                    )
                )


# ---------------------------------------------------------------------------
# Unified node-scoped structural scanner (P1-4, P1-5, P2-2)
# ---------------------------------------------------------------------------

def _parse_wire_directive_at(
    code: Sequence[Token],
    pairs: dict[int, int],
    at_idx: int,
    limit: int,
) -> tuple[tuple[str, str] | None, int]:
    """If `code[at_idx]` is `@directive[(...)]`, return `((ctrl, role) | None, next_idx)`."""
    if at_idx >= limit or not (code[at_idx].kind == "PUNCT" and code[at_idx].text == "@"):
        return None, at_idx
    if at_idx + 1 >= limit or code[at_idx + 1].kind != "IDENT":
        return None, at_idx + 1
    dname = code[at_idx + 1].text
    idx = at_idx + 2
    wire_pair: tuple[str, str] | None = None
    if idx < limit and code[idx].kind == "PUNCT" and code[idx].text == "(" and idx in pairs and pairs[idx] < limit:
        close = pairs[idx]
        if dname == "wire":
            segs, _ = _parse_qualified_path(code, idx + 1, close)
            if len(segs) == 3 and segs[0] == "headless":
                wire_pair = (segs[1], segs[2])
        idx = close + 1
    return wire_pair, idx


def _scan_part_spec(
    code: Sequence[Token],
    pairs: dict[int, int],
    as_idx: int,
    limit: int,
) -> PartSpecInfo | None:
    """Parse `as [export] part <name> [= <inner>] [: Skin<...>] [@deprecated[(...)]]`."""
    idx = as_idx + 1
    if idx >= limit:
        return None
    exported = False
    if code[idx].kind == "IDENT" and code[idx].text == "export":
        exported = True
        idx += 1
    if idx >= limit or not (code[idx].kind == "IDENT" and code[idx].text == "part"):
        return None
    idx += 1
    if idx >= limit or code[idx].kind != "IDENT":
        return None
    role_tok = code[idx]
    idx += 1
    inner_tok: Token | None = None
    if idx + 1 < limit and code[idx].kind == "PUNCT" and code[idx].text == "=" and code[idx + 1].kind == "IDENT":
        inner_tok = code[idx + 1]
        idx += 2
    has_skin = False
    if (
        idx + 1 < limit
        and code[idx].kind == "PUNCT"
        and code[idx].text == ":"
        and code[idx + 1].kind == "IDENT"
        and code[idx + 1].text == "Skin"
    ):
        has_skin = True
        idx = _skip_angle_list(code, idx + 2, limit)
    # P2-2: Consume trailing `@deprecated[(...)]` declaration suffixes attached to PartSpec.
    has_deprecated = False
    while (
        idx + 1 < limit
        and code[idx].kind == "PUNCT"
        and code[idx].text == "@"
        and code[idx + 1].kind == "IDENT"
        and code[idx + 1].text == "deprecated"
    ):
        has_deprecated = True
        idx += 2
        if idx < limit and code[idx].kind == "PUNCT" and code[idx].text == "(" and idx in pairs and pairs[idx] < limit:
            idx = pairs[idx] + 1
    return PartSpecInfo(
        as_idx=as_idx,
        end_idx=idx,
        exported=exported,
        role=role_tok.text,
        role_tok=role_tok,
        inner=inner_tok.text if inner_tok else None,
        has_skin=has_skin,
        has_deprecated=has_deprecated,
    )


_EXPR_CONT_OPS = frozenset({
    ".", "?.", "??", "||", "&&", "?", ":", "+", "-", "*", "/", "%",
    "==", "!=", "<", "<=", ">", ">=", "=>", "->",
})


def _skip_simple_statement(
    src: str,
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
) -> int:
    """Advance past a newline- or semicolon-terminated statement, skipping balanced `()[]{}`."""
    i = start
    while i < end:
        t = code[i]
        if t.kind == "PUNCT":
            if t.text == ";":
                return i + 1
            if t.text in ("(", "[", "{") and i in pairs and pairs[i] < end:
                closed = pairs[i]
                nxt = closed + 1
                if nxt >= end:
                    return nxt
                if code[nxt].kind == "PUNCT" and code[nxt].text == ";":
                    return nxt + 1
                if _has_newline_between(src, code[closed], code[nxt]):
                    if not (code[nxt].kind == "PUNCT" and code[nxt].text in _EXPR_CONT_OPS):
                        return nxt
                i = nxt
                continue
        if i + 1 < end and _has_newline_between(src, t, code[i + 1]):
            nxt = code[i + 1]
            # Continue across newline if this token ends with a binary/assign operator or next starts with one.
            # Exclude `>` / `>>` because closing generic type lists (`Skin<Paint>`, `List<T>`) end statements.
            prev_continues = t.kind == "PUNCT" and t.text in (
                "=", ":", "=>", "->", "?", "??", "||", "&&", "==", "!=", "<", "<=", ">=",
                "+", "-", "*", "/", "%", ".", "?.", "::", "<=>", "<=>?", ":=", ",",
            )
            next_continues = nxt.kind == "PUNCT" and nxt.text in _EXPR_CONT_OPS
            if not prev_continues and not next_continues:
                return i + 1
        i += 1
    return end


def _scan_retained_nodes_in_block(
    src: str,
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
    *,
    enclosing_node: RetainedNode | None,
    node_depth: int,
    out: list[RetainedNode],
) -> None:
    """Structurally scan retained nodes inside a ComponentBody, NodeBody, or control-flow block."""
    i = start
    while i < end:
        tok = code[i]

        # Skip stray semicolons.
        if tok.kind == "PUNCT" and tok.text == ";":
            i += 1
            continue

        # 1. Standalone `@directive[(...)]` at item position belongs to `enclosing_node`!
        if tok.kind == "PUNCT" and tok.text == "@":
            wire_pair, nxt = _parse_wire_directive_at(code, pairs, i, end)
            if wire_pair is not None and enclosing_node is not None:
                enclosing_node.existing_wires.append(wire_pair)
            i = nxt
            continue

        if tok.kind != "IDENT":
            if tok.kind == "PUNCT" and tok.text in ("(", "[", "{") and i in pairs and pairs[i] < end:
                i = pairs[i] + 1
            else:
                i += 1
            continue

        word = tok.text

        # 2. Style/handler/declaration items that do NOT contain retained children.
        if word in ("state", "computed", "out", "let", "provide", "consume", "event"):
            i = _skip_simple_statement(src, code, pairs, i + 1, end)
            continue

        if word == "state_scope":
            i += 2 if i + 1 < end and code[i + 1].kind == "IDENT" else 1
            continue

        if word in ("choreography", "command_context", "override"):
            k = i + 1
            while k < end:
                if code[k].kind == "PUNCT":
                    if code[k].text in ("(", "[") and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        continue
                    if code[k].text == "{" and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        break
                k += 1
            i = k
            continue

        if word == "on":
            k = i + 1
            while k < end:
                t = code[k]
                if t.kind == "PUNCT":
                    if t.text in ("(", "[") and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        continue
                    if t.text == "{" and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        break
                    if t.text == "=>":
                        if k + 1 < end and code[k + 1].kind == "PUNCT" and code[k + 1].text == "{" and (k + 1) in pairs and pairs[k + 1] < end:
                            k = pairs[k + 1] + 1
                        else:
                            k = _skip_simple_statement(src, code, pairs, k + 1, end)
                        break
                k += 1
            i = k
            continue

        if word == "when":
            k = i + 1
            while k < end:
                t = code[k]
                if t.kind == "PUNCT":
                    if t.text in ("(", "[") and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        continue
                    if t.text == "{" and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        # Consume chained `else when ... { ... }` / `else { ... }`.
                        while k < end and code[k].kind == "IDENT" and code[k].text == "else":
                            m = k + 1
                            while m < end:
                                mt = code[m]
                                if mt.kind == "PUNCT":
                                    if mt.text in ("(", "[") and m in pairs and pairs[m] < end:
                                        m = pairs[m] + 1
                                        continue
                                    if mt.text == "{" and m in pairs and pairs[m] < end:
                                        m = pairs[m] + 1
                                        break
                                m += 1
                            k = m
                        break
                k += 1
            i = k
            continue

        if word == "export":
            k = i + 1
            if k < end and code[k].kind == "IDENT" and code[k].text in ("on", "slot", "part"):
                kind_kw = code[k].text
                k += 1
                if k < end and code[k].kind == "PUNCT" and code[k].text == "{" and k in pairs and pairs[k] < end:
                    i = pairs[k] + 1
                    continue
                # Parse single `export on/slot/part <key> [= <key>] [: Skin<...>] [@deprecated[(...)]]`
                if k < end and code[k].kind == "IDENT":
                    k += 1
                if k + 1 < end and code[k].kind == "PUNCT" and code[k].text == "=" and code[k + 1].kind == "IDENT":
                    k += 2
                if (
                    kind_kw == "part"
                    and k + 1 < end
                    and code[k].kind == "PUNCT"
                    and code[k].text == ":"
                    and code[k + 1].kind == "IDENT"
                    and code[k + 1].text == "Skin"
                ):
                    k = _skip_angle_list(code, k + 2, end)
                while k < end and code[k].kind == "PUNCT" and code[k].text == "@":
                    _, k = _parse_wire_directive_at(code, pairs, k, end)
                i = k
                continue
            i = _skip_simple_statement(src, code, pairs, k, end)
            continue

        # 3. Structural control-flow blocks containing retained nodes.
        if word == "if":
            def _find_cond_body_brace(start_k: int) -> int | None:
                c = start_k
                while c < end:
                    ct = code[c]
                    if ct.kind == "IDENT" and ct.text == "match":
                        # Skip nested `match <expr> { ... }` expression inside condition!
                        c += 1
                        while c < end:
                            if code[c].kind == "PUNCT":
                                if code[c].text in ("(", "[") and c in pairs and pairs[c] < end:
                                    c = pairs[c] + 1
                                    continue
                                if code[c].text == "{" and c in pairs and pairs[c] < end:
                                    c = pairs[c] + 1
                                    break
                            c += 1
                        continue
                    if ct.kind == "PUNCT":
                        if ct.text in ("(", "[") and c in pairs and pairs[c] < end:
                            c = pairs[c] + 1
                            continue
                        if ct.text == "{" and c in pairs and pairs[c] < end:
                            return c
                    c += 1
                return None

            body_open = _find_cond_body_brace(i + 1)
            if body_open is None:
                i += 1
                continue
            _scan_retained_nodes_in_block(
                src, code, pairs, body_open + 1, pairs[body_open],
                enclosing_node=None, node_depth=node_depth, out=out,
            )
            k = pairs[body_open] + 1
            while k < end and code[k].kind == "IDENT" and code[k].text == "else":
                else_body = _find_cond_body_brace(k + 1)
                if else_body is None:
                    k += 1
                    break
                _scan_retained_nodes_in_block(
                    src, code, pairs, else_body + 1, pairs[else_body],
                    enclosing_node=None, node_depth=node_depth, out=out,
                )
                k = pairs[else_body] + 1
            i = k
            continue

        if word == "for":
            k = i + 1
            while k < end:
                t = code[k]
                if t.kind == "PUNCT":
                    if t.text in ("(", "[") and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        continue
                    if t.text == "{" and k in pairs and pairs[k] < end:
                        _scan_retained_nodes_in_block(
                            src, code, pairs, k + 1, pairs[k],
                            enclosing_node=None, node_depth=max(node_depth, 1), out=out,
                        )
                        k = pairs[k] + 1
                        break
                k += 1
            i = k
            continue

        if word == "match":
            k = i + 1
            while k < end:
                t = code[k]
                if t.kind == "PUNCT":
                    if t.text in ("(", "[") and k in pairs and pairs[k] < end:
                        k = pairs[k] + 1
                        continue
                    if t.text == "{" and k in pairs and pairs[k] < end:
                        m_close = pairs[k]
                        # Walk match arms sequentially (block arms `{ ... }` need not be comma-separated!).
                        arm = k + 1
                        while arm < m_close:
                            if code[arm].kind == "PUNCT" and code[arm].text == ",":
                                arm += 1
                                continue
                            # Find top-level `=>` for this arm.
                            arrow = None
                            a = arm
                            while a < m_close:
                                at = code[a]
                                if at.kind == "PUNCT":
                                    if at.text in ("(", "[", "{") and a in pairs and pairs[a] < m_close:
                                        a = pairs[a] + 1
                                        continue
                                    if at.text == "=>":
                                        arrow = a
                                        break
                                a += 1
                            if arrow is None:
                                break
                            body_s = arrow + 1
                            if body_s >= m_close:
                                break
                            if (
                                code[body_s].kind == "PUNCT"
                                and code[body_s].text == "{"
                                and body_s in pairs
                                and pairs[body_s] < m_close
                            ):
                                arm_body_close = pairs[body_s]
                                _scan_retained_nodes_in_block(
                                    src, code, pairs, body_s + 1, arm_body_close,
                                    enclosing_node=None, node_depth=node_depth, out=out,
                                )
                                arm = arm_body_close + 1
                                if arm < m_close and code[arm].kind == "PUNCT" and code[arm].text == ",":
                                    arm += 1
                            else:
                                # Non-block arm: scan up to next top-level `,` or `m_close`.
                                arm_end = body_s
                                while arm_end < m_close:
                                    et = code[arm_end]
                                    if et.kind == "PUNCT":
                                        if et.text in ("(", "[", "{") and arm_end in pairs and pairs[arm_end] < m_close:
                                            arm_end = pairs[arm_end] + 1
                                            continue
                                        if et.text == ",":
                                            break
                                    arm_end += 1
                                _scan_retained_nodes_in_block(
                                    src, code, pairs, body_s, arm_end,
                                    enclosing_node=None, node_depth=node_depth, out=out,
                                )
                                arm = arm_end + 1
                        k = m_close + 1
                        break
                k += 1
            i = k
            continue

        if word in ("slot", "fill"):
            k = i + 1
            # Optional slot name (on same line).
            if k < end and code[k].kind == "IDENT" and not _has_newline_between(src, code[k - 1], code[k]):
                k += 1
            # Optional `(...)` args.
            if k < end and code[k].kind == "PUNCT" and code[k].text == "(" and k in pairs and pairs[k] < end:
                k = pairs[k] + 1
            # Optional `-> slot [name]` delegation.
            if k < end and code[k].kind == "PUNCT" and code[k].text == "->":
                k += 1
                if k < end and code[k].kind == "IDENT" and code[k].text == "slot":
                    k += 1
                if k < end and code[k].kind == "IDENT" and not _has_newline_between(src, code[k - 1], code[k]):
                    k += 1
            # Optional `@deprecated(...)` suffix.
            while k < end and code[k].kind == "PUNCT" and code[k].text == "@":
                _, k = _parse_wire_directive_at(code, pairs, k, end)
            # Optional `{ fallback/fill body }`.
            if k < end and code[k].kind == "PUNCT" and code[k].text == "{" and k in pairs and pairs[k] < end:
                _scan_retained_nodes_in_block(
                    src, code, pairs, k + 1, pairs[k],
                    enclosing_node=None, node_depth=max(node_depth, 1), out=out,
                )
                k = pairs[k] + 1
            i = k
            continue

        # 4. Property binding inside a NodeBody or SkinMatch arm (`bg: #fff`, `opacity: 0.5`).
        if i + 1 < end and code[i + 1].kind == "PUNCT" and code[i + 1].text in (":", "<=>", "<=>?", ":="):
            i = _skip_simple_statement(src, code, pairs, i + 2, end)
            continue

        if word in ("else", "as", "part", "key", "in"):
            i += 1
            continue

        # 5. Retained node: `PathRef [&handle] [(Actuals)] (<suffix>)* [{ NodeBody }]`
        segs, j = _parse_qualified_path(code, i, end)
        is_qualified = len(segs) > 1
        # Handle optional turbofish `Tag::<T>`.
        while j + 1 < end and code[j].kind == "PUNCT" and code[j].text == "::" and code[j + 1].kind == "PUNCT" and code[j + 1].text == "<":
            is_qualified = True
            nxt = _skip_angle_list(code, j + 1, end)
            if nxt == j + 1:
                break
            j = nxt

        # Optional `&handle` on the same line (or before `(`).
        if (
            j + 1 < end
            and code[j].kind == "PUNCT"
            and code[j].text == "&"
            and code[j + 1].kind == "IDENT"
            and not _has_newline_between(src, code[j - 1], code[j])
        ):
            j += 2

        lparen: int | None = None
        rparen: int | None = None
        inline_wires: list[tuple[str, str]] = []
        if (
            j < end
            and code[j].kind == "PUNCT"
            and code[j].text == "("
            and j in pairs
            and pairs[j] < end
            and not _has_newline_between(src, code[j - 1], code[j])
        ):
            lparen = j
            rparen = pairs[j]
            # Collect any inline `@wire(...)` inside `Actuals`.
            inner = lparen + 1
            while inner < rparen:
                if code[inner].kind == "PUNCT" and code[inner].text == "@":
                    wp, inner = _parse_wire_directive_at(code, pairs, inner, rparen)
                    if wp is not None:
                        inline_wires.append(wp)
                    continue
                if code[inner].kind == "PUNCT" and code[inner].text in ("(", "[", "{") and inner in pairs and pairs[inner] < rparen:
                    inner = pairs[inner] + 1
                else:
                    inner += 1
            j = rparen + 1

        node = RetainedNode(
            start_idx=i,
            path_segments=tuple(segs),
            is_qualified=is_qualified,
            node_depth=node_depth,
            lparen=lparen,
            rparen=rparen,
            existing_wires=inline_wires,
        )

        # Parse header suffixes (`@directive`, `as [export] part ...`, `state_scope name`)
        # matching `crates/fret-syntax/src/parser/body.rs:140-191`.
        while j < end:
            t = code[j]
            if t.kind == "PUNCT" and t.text == "@":
                wp, j = _parse_wire_directive_at(code, pairs, j, end)
                if wp is not None:
                    node.existing_wires.append(wp)
                continue
            if t.kind == "IDENT" and t.text == "as":
                spec = _scan_part_spec(code, pairs, j, end)
                if spec is not None:
                    node.part_specs.append(spec)
                    j = spec.end_idx
                    continue
                break
            if t.kind == "IDENT" and t.text == "state_scope" and j + 1 < end and code[j + 1].kind == "IDENT":
                j += 2
                continue
            break

        out.append(node)

        # Optional `{ NodeBody }` (allowed on same line or next line, matching `body.rs:141`).
        if j < end and code[j].kind == "PUNCT" and code[j].text == "{" and j in pairs and pairs[j] < end:
            body_end = pairs[j]
            _scan_retained_nodes_in_block(
                src, code, pairs, j + 1, body_end,
                enclosing_node=node, node_depth=node_depth + 1, out=out,
            )
            j = body_end + 1

        i = j


# ---------------------------------------------------------------------------
# Rule 2: `as [export] part` -> `@wire(headless::<Controller>::<Role>)`
# ---------------------------------------------------------------------------

def _migrate_component_wires(
    src: str,
    all_tokens: Sequence[Token],
    code: Sequence[Token],
    nodes: Sequence[RetainedNode],
    comp: ComponentSpan,
    wire_table: WireTable,
    edits: list[TextEdit],
    manual: list[ManualItem],
) -> None:
    is_two_seg_headless = len(comp.wraps_segments) == 2 and comp.wraps_segments[0] == "headless"
    ctrl = wire_table.by_name.get(comp.wraps_segments[1]) if is_two_seg_headless else None

    for node in nodes:
        if not node.part_specs:
            continue
        # Track every `@wire(C, R)` already present or added on THIS node (node-scoped deduplication).
        effective_wires: set[tuple[str, str]] = set(node.existing_wires)

        for spec in node.part_specs:
            role_key = spec.role
            as_start = code[spec.as_idx].start
            spec_end_offset = code[spec.end_idx - 1].end
            line = _line_number(src, as_start)

            if ctrl is None:
                if not spec.exported and role_key != "root":
                    manual.append(
                        ManualItem(
                            line=line,
                            category="unwrapped-as-part",
                            message=(
                                f"component `{comp.name}` declares internal `as part {role_key}` "
                                "without `wraps headless::<Controller>` — verify whether to add "
                                "`wraps headless::<Controller>::<Role>` or `@wire(...)`"
                            ),
                        )
                    )
                continue

            role_info = ctrl.roles_by_key.get(role_key)
            if role_info is None:
                if not spec.exported and role_key != "root":
                    manual.append(
                        ManualItem(
                            line=line,
                            category="unknown-controller-part",
                            message=(
                                f"component `{comp.name}` wraps `headless::{ctrl.name}` with "
                                f"unrecognized `as part {role_key}` (not in 50-controller wire table)"
                            ),
                        )
                    )
                continue

            target = (ctrl.name, role_info.nominal)
            wire_expr = f"@wire(headless::{ctrl.name}::{role_info.nominal})"

            # P2-2: Never strip internal `as part <role>` when `@deprecated(...)` is attached to it.
            if not spec.exported and spec.has_deprecated:
                manual.append(
                    ManualItem(
                        line=line,
                        category="wire-part-deprecated",
                        message=(
                            f"component `{comp.name}` attaches `@deprecated` to internal "
                            f"`as part {role_key}`; review manually before converting to `{wire_expr}`"
                        ),
                    )
                )
                continue

            # P1-5: Report conflict if this node already carries a different explicit `@wire(...)` role.
            conflicts = sorted(w for w in effective_wires if w != target)
            if conflicts:
                existing_str = ", ".join(f"@wire(headless::{c}::{r})" for c, r in conflicts)
                manual.append(
                    ManualItem(
                        line=line,
                        category="wire-conflict",
                        message=(
                            f"component `{comp.name}` node already carries {existing_str} "
                            f"which conflicts with `{wire_expr}` inferred from `as "
                            f"{'export ' if spec.exported else ''}part {role_key}`"
                        ),
                    )
                )
                continue

            already_wired = target in effective_wires

            if not spec.exported:
                if spec.inner is not None:
                    manual.append(
                        ManualItem(
                            line=line,
                            category="wire-part-relay",
                            message=(
                                f"component `{comp.name}` relays `as part {role_key} = {spec.inner}` "
                                f"for `headless::{ctrl.name}::{role_info.nominal}` — "
                                "migrate target component with `wraps headless::"
                                f"{ctrl.name}::{role_info.nominal}` or attach `{wire_expr}` manually"
                            ),
                        )
                    )
                elif spec.has_skin:
                    manual.append(
                        ManualItem(
                            line=line,
                            category="wire-part-skin",
                            message=(
                                f"component `{comp.name}` has non-export `as part {role_key}: Skin<...>`; "
                                f"review manually for `{wire_expr}`"
                            ),
                        )
                    )
                elif not already_wired:
                    if _has_comment_in_range(all_tokens, as_start, spec_end_offset):
                        manual.append(
                            ManualItem(
                                line=line,
                                category="wire-part-comment",
                                message=(
                                    f"component `{comp.name}` `as part {role_key}` contains a comment; "
                                    f"replace with `{wire_expr}` manually"
                                ),
                            )
                        )
                    else:
                        edits.append(
                            TextEdit(as_start, spec_end_offset, wire_expr, "as-part-to-wire")
                        )
                        effective_wires.add(target)
            else:
                if not already_wired:
                    edits.append(
                        TextEdit(
                            as_start,
                            as_start,
                            f"{wire_expr} ",
                            "export-part-attach-wire",
                        )
                    )
                    effective_wires.add(target)
                    if spec.inner is not None and spec.inner != role_key and spec.inner != "root":
                        manual.append(
                            ManualItem(
                                line=line,
                                category="export-part-relay-verify",
                                message=(
                                    f"component `{comp.name}` attached `{wire_expr}` alongside "
                                    f"`as export part {role_key} = {spec.inner}`; verify whether "
                                    f"the inner component should wrap `headless::{ctrl.name}::{role_info.nominal}`"
                                ),
                            )
                        )


# ---------------------------------------------------------------------------
# Rule 3: String headless enum props -> Prelude dot-members (P1-1, P1-4)
# ---------------------------------------------------------------------------

def _controller_for_enum_node(
    node: RetainedNode,
    comp: ComponentSpan,
    wire_table: WireTable,
) -> tuple[ControllerInfo | None, bool]:
    """Return `(controller_info, is_ambiguous)` for a retained node call.

    Only returns a confirmed `ControllerInfo` for:
    1. Unqualified native controller tags (`tabs(...)`, `command_palette(...)`, `button(...)`).
    2. Verified unqualified primitive root host nodes (`node_depth == 0`) of a
       `wraps headless::<Controller>` component.
    Returns `(ctrl, True)` when a direct root of `wraps headless::<Controller>` is a user or
    qualified component (do not rewrite; emit manual advisory if string enum props appear).
    """
    if not node.path_segments:
        return None, False

    if not node.is_qualified:
        tag = node.path_segments[0]
        if tag in wire_table.by_tag:
            return wire_table.by_tag[tag], False
        if tag == "button" and "base_button" in wire_table.by_tag:
            return wire_table.by_tag["base_button"], False

    if (
        len(comp.wraps_segments) == 2
        and comp.wraps_segments[0] == "headless"
        and comp.wraps_segments[1] in wire_table.by_name
        and node.node_depth == 0
    ):
        wrapped_ctrl = wire_table.by_name[comp.wraps_segments[1]]
        if not node.is_qualified and node.path_segments[0] in wire_table.builtin_primitives:
            return wrapped_ctrl, False
        return wrapped_ctrl, True

    return None, False


def _collect_enum_string_edits_in_expr(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
    allowed: frozenset[str],
    edits: list[TextEdit],
) -> int:
    """Convert string literals in output value positions of an enum prop expression; return count."""
    if start >= end:
        return 0
    while (
        code[start].kind == "PUNCT"
        and code[start].text == "("
        and pairs.get(start) == end - 1
    ):
        start += 1
        end -= 1
        if start >= end:
            return 0

    # Case 1: direct string literal `"horizontal"`.
    if end - start == 1:
        val = _decode_simple_string(code[start])
        if val is not None and val in allowed:
            edits.append(
                TextEdit(code[start].start, code[start].end, f".{val}", "string-enum-to-dot")
            )
            return 1
        return 0

    # Case 2: `match <scrutinee> { pat => <arm_expr>, ... }`.
    if code[start].kind == "IDENT" and code[start].text == "match":
        brace = start + 1
        while brace < end:
            if code[brace].kind == "PUNCT" and code[brace].text == "{" and brace in pairs:
                break
            if code[brace].kind == "PUNCT" and code[brace].text in ("(", "[") and brace in pairs:
                brace = pairs[brace] + 1
            else:
                brace += 1
        if brace < end and pairs.get(brace) == end - 1:
            matched = 0
            for arm_start, arm_end in _split_expr_commas(code, pairs, brace + 1, end - 1):
                arrow = None
                k = arm_start
                while k < arm_end:
                    t = code[k]
                    if t.kind == "PUNCT":
                        if t.text in ("(", "[", "{") and k in pairs and pairs[k] < arm_end:
                            k = pairs[k] + 1
                            continue
                        if t.text == "=>":
                            arrow = k
                            break
                    k += 1
                if arrow is not None and arrow + 1 < arm_end:
                    matched += _collect_enum_string_edits_in_expr(
                        code, pairs, arrow + 1, arm_end, allowed, edits
                    )
            return matched
        return 0

    # Case 3: ternary `<cond> ? <then_expr> : <else_expr>`.
    q_idx = None
    c_idx = None
    ternary_depth = 0
    k = start
    while k < end:
        t = code[k]
        if t.kind == "PUNCT":
            if t.text in ("(", "[", "{") and k in pairs and pairs[k] < end:
                k = pairs[k] + 1
                continue
            if t.text == "?":
                if q_idx is None:
                    q_idx = k
                else:
                    ternary_depth += 1
            elif t.text == ":" and q_idx is not None:
                if ternary_depth == 0:
                    c_idx = k
                    break
                ternary_depth -= 1
        k += 1
    if q_idx is not None and c_idx is not None:
        c1 = _collect_enum_string_edits_in_expr(code, pairs, q_idx + 1, c_idx, allowed, edits)
        c2 = _collect_enum_string_edits_in_expr(code, pairs, c_idx + 1, end, allowed, edits)
        return c1 + c2
    return 0


def _migrate_component_enum_props(
    src: str,
    code: Sequence[Token],
    pairs: dict[int, int],
    nodes: Sequence[RetainedNode],
    comp: ComponentSpan,
    wire_table: WireTable,
    edits: list[TextEdit],
    manual: list[ManualItem],
) -> None:
    for node in nodes:
        if node.lparen is None or node.rparen is None:
            continue
        ctrl, is_ambiguous = _controller_for_enum_node(node, comp, wire_table)
        if ctrl is None or not ctrl.enum_props:
            continue
        for a_start, a_end in _split_expr_commas(code, pairs, node.lparen + 1, node.rparen):
            if (
                a_end - a_start >= 3
                and code[a_start].kind == "IDENT"
                and code[a_start + 1].kind == "PUNCT"
                and code[a_start + 1].text == ":"
            ):
                prop_name = code[a_start].text
                allowed = ctrl.enum_props.get(prop_name)
                if allowed is None:
                    continue
                if is_ambiguous:
                    probe: list[TextEdit] = []
                    if _collect_enum_string_edits_in_expr(
                        code, pairs, a_start + 2, a_end, allowed, probe
                    ) > 0:
                        call_spelling = "::".join(node.path_segments)
                        manual.append(
                            ManualItem(
                                line=_line_number(src, code[a_start].start),
                                category="ambiguous-enum-prop",
                                message=(
                                    f"component `{comp.name}` passes string literal to `{prop_name}` on "
                                    f"`{call_spelling}(...)` inside `wraps headless::{ctrl.name}`; "
                                    "verify whether this component prop expects a Prelude dot-enum"
                                ),
                            )
                        )
                else:
                    _collect_enum_string_edits_in_expr(
                        code, pairs, a_start + 2, a_end, allowed, edits
                    )


# ---------------------------------------------------------------------------
# Rule 4: Optional `--clean-defaults` (P1-4 qualified path safe)
# ---------------------------------------------------------------------------

def _removal_span_for_arg(
    src: str,
    all_tokens: Sequence[Token],
    code: Sequence[Token],
    lparen: int,
    rparen: int,
    args: Sequence[tuple[int, int]],
    arg_pos: int,
) -> tuple[int, int] | None:
    """Compute a clean deletion range for argument `args[arg_pos]`, preserving formatting and comments."""
    a_start, a_end = args[arg_pos]
    tok_start = code[a_start].start
    tok_end = code[a_end - 1].end

    if _has_comment_in_range(all_tokens, tok_start, tok_end):
        return None

    has_trailing_comma = (
        a_end < rparen and code[a_end].kind == "PUNCT" and code[a_end].text == ","
    )
    is_multiline = "\n" in src[code[lparen].start:code[rparen].end]

    if is_multiline:
        line_start = src.rfind("\n", 0, tok_start)
        line_start = 0 if line_start < 0 else line_start + 1
        end_offset = code[a_end].end if has_trailing_comma else tok_end
        after_end = end_offset
        while after_end < len(src) and src[after_end] in " \t":
            after_end += 1
        newline_len = 0
        if src.startswith("\r\n", after_end):
            newline_len = 2
        elif after_end < len(src) and src[after_end] == "\n":
            newline_len = 1
        if src[line_start:tok_start].strip() == "" and newline_len > 0:
            rm_start, rm_end = line_start, after_end + newline_len
            if not _has_comment_in_range(all_tokens, rm_start, rm_end):
                return (rm_start, rm_end)

    if arg_pos + 1 < len(args) and has_trailing_comma:
        next_start = code[args[arg_pos + 1][0]].start
        if not _has_comment_in_range(all_tokens, tok_start, next_start):
            return (tok_start, next_start)
    elif arg_pos > 0:
        prev_end = code[args[arg_pos - 1][1] - 1].end
        rm_end = code[a_end].end if has_trailing_comma else tok_end
        if not _has_comment_in_range(all_tokens, prev_end, rm_end):
            return (prev_end, rm_end)
    else:
        rm_end = code[a_end].end if has_trailing_comma else tok_end
        if not _has_comment_in_range(all_tokens, tok_start, rm_end):
            return (tok_start, rm_end)
    return None


def _clean_component_defaults(
    src: str,
    all_tokens: Sequence[Token],
    code: Sequence[Token],
    pairs: dict[int, int],
    nodes: Sequence[RetainedNode],
    edits: list[TextEdit],
) -> None:
    for node in nodes:
        if node.lparen is None or node.rparen is None or node.is_qualified or len(node.path_segments) != 1:
            continue
        tag = node.path_segments[0]
        if tag not in ("text", "rich_text", "icon"):
            continue
        args = _split_expr_commas(code, pairs, node.lparen + 1, node.rparen)
        if not args:
            continue

        if tag in ("text", "rich_text"):
            for idx, (a_start, a_end) in enumerate(args):
                if (
                    a_end - a_start == 3
                    and code[a_start].kind == "IDENT"
                    and code[a_start].text == "selectable"
                    and code[a_start + 1].kind == "PUNCT"
                    and code[a_start + 1].text == ":"
                    and code[a_start + 2].kind == "IDENT"
                    and code[a_start + 2].text == "false"
                ):
                    span = _removal_span_for_arg(
                        src, all_tokens, code, node.lparen, node.rparen, args, idx
                    )
                    if span is not None:
                        edits.append(TextEdit(span[0], span[1], "", "clean-default-selectable"))
                    break
        elif tag == "icon":
            has_a11y_label = False
            has_root_spread = False
            decorative_idx: int | None = None
            for idx, (a_start, a_end) in enumerate(args):
                if code[a_start].kind == "PUNCT" and code[a_start].text == "...":
                    has_root_spread = True
                elif (
                    a_end - a_start >= 2
                    and code[a_start].kind == "IDENT"
                    and code[a_start + 1].kind == "PUNCT"
                    and code[a_start + 1].text == ":"
                ):
                    key = code[a_start].text
                    if key in ("a11y_label", "aria_label"):
                        has_a11y_label = True
                    elif (
                        key == "a11y"
                        and a_end - a_start == 4
                        and code[a_start + 2].kind == "PUNCT"
                        and code[a_start + 2].text == "."
                        and code[a_start + 3].kind == "IDENT"
                        and code[a_start + 3].text == "decorative"
                    ):
                        decorative_idx = idx
            if decorative_idx is not None and not has_a11y_label and not has_root_spread:
                span = _removal_span_for_arg(
                    src, all_tokens, code, node.lparen, node.rparen, args, decorative_idx
                )
                if span is not None:
                    edits.append(TextEdit(span[0], span[1], "", "clean-default-icon-a11y"))


# ---------------------------------------------------------------------------
# Public migration entry point
# ---------------------------------------------------------------------------

def migrate_source(
    src: str,
    wire_table: WireTable,
    *,
    clean_defaults: bool = False,
) -> MigrationResult:
    """Transform one `.fret` source string deterministically and idempotently."""
    all_tokens = lex_fret(src)
    code = [tok for tok in all_tokens if not tok.is_trivia]
    pairs = _build_bracket_pairs(code)
    components = _find_components(code, pairs)

    edits: list[TextEdit] = []
    manual: list[ManualItem] = []

    for comp in components:
        nodes: list[RetainedNode] = []
        _scan_retained_nodes_in_block(
            src,
            code,
            pairs,
            comp.body_open + 1,
            comp.body_close,
            enclosing_node=None,
            node_depth=0,
            out=nodes,
        )
        _migrate_component_params(src, all_tokens, code, pairs, comp, wire_table, edits, manual)
        _migrate_component_wires(src, all_tokens, code, nodes, comp, wire_table, edits, manual)
        _migrate_component_enum_props(src, code, pairs, nodes, comp, wire_table, edits, manual)
        if clean_defaults:
            _clean_component_defaults(src, all_tokens, code, pairs, nodes, edits)

    migrated, counts = _apply_edits(src, edits)
    if "inout-relay-strip-null" in counts:
        del counts["inout-relay-strip-null"]
    manual.sort(key=lambda item: (item.line, item.category, item.message))
    return MigrationResult(source=src, migrated=migrated, counts=counts, manual_items=manual)


def iter_fret_files(paths: Iterable[Path]) -> list[Path]:
    files: list[Path] = []
    seen: set[Path] = set()
    for raw in paths:
        path = raw.resolve()
        if path.is_file():
            if path.suffix == ".fret" and path not in seen:
                seen.add(path)
                files.append(path)
        elif path.is_dir():
            for child in sorted(path.rglob("*.fret")):
                resolved = child.resolve()
                if resolved not in seen:
                    seen.add(resolved)
                    files.append(resolved)
        else:
            raise FileNotFoundError(f"Path not found: {raw}")
    files.sort()
    return files


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Idempotent ADR-0029 codemod for @fret(1) modules."
    )
    parser.add_argument(
        "paths",
        nargs="+",
        type=Path,
        help="One or more .fret files or directories to scan recursively.",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--check",
        action="store_true",
        help="Dry-run mode: never write files; exit 1 if any file would change.",
    )
    mode.add_argument(
        "--write",
        action="store_true",
        help="Write migrated files in place.",
    )
    parser.add_argument(
        "--diff",
        action="store_true",
        help="Print unified diffs for modified files.",
    )
    parser.add_argument(
        "--clean-defaults",
        action="store_true",
        help="Also strip redundant `selectable: false` on text/rich_text and `a11y: .decorative` on icon.",
    )
    parser.add_argument(
        "--report-manual",
        action="store_true",
        help="Print items requiring manual review or verification.",
    )
    parser.add_argument(
        "--wire-table",
        type=Path,
        default=DEFAULT_WIRE_TABLE,
        help="Path to crates/fret-compiler/src/hir/wire_table.rs.",
    )
    parser.add_argument(
        "--schema",
        type=Path,
        default=DEFAULT_SCHEMA_RS,
        help="Path to crates/fret-loader/src/schema.rs.",
    )
    parser.add_argument(
        "--controls-dir",
        type=Path,
        default=DEFAULT_CONTROLS_DIR,
        help="Path to crates/fret-base/src/controls directory.",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    wire_table = load_wire_table(args.wire_table, args.schema, args.controls_dir)
    files = iter_fret_files(args.paths)

    total_counts: Counter[str] = Counter()
    total_manual: Counter[str] = Counter()
    changed_files = 0
    manual_lines: list[str] = []

    for file_path in files:
        try:
            display_path = file_path.relative_to(Path.cwd().resolve()).as_posix()
        except ValueError:
            display_path = file_path.as_posix()

        # P1-6: Read & write exact UTF-8 bytes so CRLF/LF/mixed endings and raw strings are lossless.
        src = file_path.read_bytes().decode("utf-8")
        result = migrate_source(src, wire_table, clean_defaults=args.clean_defaults)
        total_counts.update(result.counts)

        if result.changed:
            changed_files += 1
            if args.diff:
                diff = difflib.unified_diff(
                    src.splitlines(keepends=True),
                    result.migrated.splitlines(keepends=True),
                    fromfile=f"a/{display_path}",
                    tofile=f"b/{display_path}",
                )
                sys.stdout.writelines(diff)
            if args.write:
                file_path.write_bytes(result.migrated.encode("utf-8"))

        for item in result.manual_items:
            total_manual[item.category] += 1
            if args.report_manual:
                manual_lines.append(f"  {display_path}:{item.line} [{item.category}] {item.message}")

    print(
        f"Scanned {len(files)} .fret file(s) "
        f"(wire table: {len(wire_table.by_name)} controllers, "
        f"{sum(len(c.roles_by_key) for c in wire_table.by_name.values())} roles)."
    )
    print(f"Files with changes: {changed_files}")
    if total_counts:
        print("Transformations:")
        for key, value in sorted(total_counts.items()):
            print(f"  {key}: {value}")
    else:
        print("Transformations: none")

    if args.report_manual:
        print(f"Manual review items: {sum(total_manual.values())}")
        for key, value in sorted(total_manual.items()):
            print(f"  {key}: {value}")
        for line in manual_lines:
            print(line)

    if args.check and changed_files > 0:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
