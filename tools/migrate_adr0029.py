#!/usr/bin/env python3
"""Idempotent, lossless ADR-0029 codemod for `@fret(1)` source modules.

Parses `crates/fret-compiler/src/hir/wire_table.rs` (50-controller canonical wire
table) and `crates/fret-loader/src/schema.rs` (`CONTROLLER_KEYWORDS`) directly at
runtime as single sources of truth. Uses a lossless `@fret(1)` lexer so strings,
raw strings, format strings, comments, whitespace, and line endings are preserved
byte-for-byte.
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


# ---------------------------------------------------------------------------
# SSOT parsers (wire_table.rs + schema.rs)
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


@dataclass(frozen=True)
class WireTable:
    by_name: dict[str, ControllerInfo]
    by_tag: dict[str, ControllerInfo]
    enum_props: dict[str, frozenset[str]]


_CATALOG_BLOCK_RE = re.compile(r"catalog!\s*\{(.*)\}", re.DOTALL)
_CONTROLLER_ENTRY_RE = re.compile(
    r'(\d+)\s+([A-Za-z_][A-Za-z0-9_]*)\s+"([^"]+)"\s*\{([^}]*)\}',
    re.DOTALL,
)
_ROLE_ENTRY_RE = re.compile(
    r'(\d+)\s+([A-Za-z_][A-Za-z0-9_]*)\s+"([^"]+)"\s+([A-Za-z_][A-Za-z0-9_]*)\s*,\s*'
    r'([^,]+?)\s*,\s*[A-Za-z_][A-Za-z0-9_]*\s*,\s*\[[^\]]*\]\s*,\s*(?:true|false)\s*;'
)


def load_enum_props(schema_path: Path = DEFAULT_SCHEMA_RS) -> dict[str, frozenset[str]]:
    """Parse `CONTROLLER_KEYWORDS` from `crates/fret-loader/src/schema.rs`."""
    if not schema_path.is_file():
        return dict(FALLBACK_ENUM_PROPS)

    text = schema_path.read_text(encoding="utf-8")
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
        return dict(FALLBACK_ENUM_PROPS)

    for key, vals in EXTRA_ENUM_PROPS.items():
        props.setdefault(key, vals)
    return props


def load_wire_table(
    wire_table_path: Path = DEFAULT_WIRE_TABLE,
    schema_path: Path = DEFAULT_SCHEMA_RS,
) -> WireTable:
    """Parse the 50-controller canonical wire table directly from `wire_table.rs`."""
    text = wire_table_path.read_text(encoding="utf-8")
    catalog_match = _CATALOG_BLOCK_RE.search(text)
    if not catalog_match:
        raise ValueError(f"Could not find `catalog! {{ ... }}` in {wire_table_path}")

    by_name: dict[str, ControllerInfo] = {}
    by_tag: dict[str, ControllerInfo] = {}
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
        ctrl = ControllerInfo(
            id=cid,
            name=cname,
            tag=ctag,
            roles_by_key=roles_by_key,
            roles_by_nominal=roles_by_nominal,
        )
        by_name[cname] = ctrl
        by_tag[ctag] = ctrl

    if not by_name:
        raise ValueError(f"Parsed 0 controllers from {wire_table_path}")

    return WireTable(
        by_name=by_name,
        by_tag=by_tag,
        enum_props=load_enum_props(schema_path),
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
    """Apply non-overlapping text edits in reverse offset order."""
    if not edits:
        return src, Counter()
    ordered = sorted(edits, key=lambda e: (e.start, e.end))
    # Verify non-overlapping edits defensively so we can never corrupt syntax.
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
# Component structural scanner
# ---------------------------------------------------------------------------

@dataclass
class ComponentSpan:
    name: str
    params_open: int
    params_close: int
    wraps_segments: list[str]
    body_open: int
    body_close: int


def _skip_angle_list(code: Sequence[Token], idx: int) -> int:
    if idx >= len(code) or not (code[idx].kind == "PUNCT" and code[idx].text == "<"):
        return idx
    depth = 0
    while idx < len(code):
        t = code[idx]
        if t.kind == "PUNCT":
            if t.text == "<":
                depth += 1
            elif t.text == ">":
                depth -= 1
                if depth == 0:
                    return idx + 1
            elif t.text == ">>":
                depth -= 2
                if depth <= 0:
                    return idx + 1
        idx += 1
    return idx


def _parse_qualified_path(code: Sequence[Token], idx: int) -> tuple[list[str], int]:
    if idx >= len(code) or code[idx].kind != "IDENT":
        return [], idx
    segs = [code[idx].text]
    idx += 1
    while (
        idx + 1 < len(code)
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
            # Skip `export (package)` preceding; we are right on `component`.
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
                    # Skip optional @deprecated(...) / @max_depth(...) before `{`.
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
# Rule 1: `inout` parameter ownership migration
# ---------------------------------------------------------------------------

def _split_top_level_commas(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
) -> list[tuple[int, int]]:
    """Split token range `[start, end)` by top-level commas (outside (), [], {}, <>)."""
    items: list[tuple[int, int]] = []
    item_start = start
    angle_depth = 0
    i = start
    while i < end:
        tok = code[i]
        if tok.kind == "PUNCT":
            if tok.text in ("(", "[", "{") and i in pairs and pairs[i] < end:
                i = pairs[i] + 1
                continue
            if tok.text == "<":
                angle_depth += 1
            elif tok.text == ">" and angle_depth > 0:
                angle_depth -= 1
            elif tok.text == ">>" and angle_depth > 0:
                angle_depth = max(0, angle_depth - 2)
            elif tok.text == "," and angle_depth == 0:
                if item_start < i:
                    items.append((item_start, i))
                item_start = i + 1
        i += 1
    if item_start < end:
        items.append((item_start, end))
    return items


def _body_mutates_binding(
    code: Sequence[Token],
    pairs: dict[int, int],
    body_open: int,
    body_close: int,
    name: str,
) -> bool:
    """Return True if component body executes `set <name>... =` or `emit write_intent(<name>, ...)`."""
    i = body_open + 1
    while i < body_close:
        tok = code[i]
        if tok.kind == "IDENT" and tok.text == "set":
            if i + 1 < body_close and code[i + 1].kind == "IDENT" and code[i + 1].text == name:
                # Confirm it's a statement `set <name>` (not a property key `set: ...`).
                if not (i + 2 < body_close and code[i + 2].kind == "PUNCT" and code[i + 2].text == ":"):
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
                # Check first argument target place root.
                if i + 2 < p_close and code[i + 2].kind == "IDENT" and code[i + 2].text == name:
                    return True
        i += 1
    return False


def _body_relays_binding(
    code: Sequence[Token],
    body_open: int,
    body_close: int,
    name: str,
) -> bool:
    """Return True if `<name>` is relayed via `<=>? <name>` or `<=> <name>`."""
    i = body_open + 1
    while i + 1 < body_close:
        if (
            code[i].kind == "PUNCT"
            and code[i].text in ("<=>?", "<=>")
            and code[i + 1].kind == "IDENT"
            and code[i + 1].text == name
        ):
            return True
        i += 1
    return False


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
    for p_start, p_end in _split_top_level_commas(code, pairs, comp.params_open + 1, comp.params_close):
        if p_start >= p_end:
            continue
        first = code[p_start]
        # Skip `...root: Props<...>`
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
        # Parameter literally named `inout: Type` (not an inout modifier).
        if p_start + 1 < p_end and code[p_start + 1].kind == "PUNCT" and code[p_start + 1].text == ":":
            continue
        # Already `inout!` or `inout?`.
        if p_start + 1 < p_end and code[p_start + 1].kind == "PUNCT" and code[p_start + 1].text in ("!", "?"):
            continue

        if p_start + 1 >= p_end or code[p_start + 1].kind != "IDENT":
            continue
        param_name = code[p_start + 1].text

        # Find `:` separating name and type.
        colon_idx = p_start + 2
        if colon_idx >= p_end or not (code[colon_idx].kind == "PUNCT" and code[colon_idx].text == ":"):
            continue

        # Find top-level `=` (default initializer) and optional `@deprecated(...)` suffix.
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
                if t.text == "<":
                    angle_depth += 1
                elif t.text == ">" and angle_depth > 0:
                    angle_depth -= 1
                elif t.text == ">>" and angle_depth > 0:
                    angle_depth = max(0, angle_depth - 2)
                elif t.text == "=" and angle_depth == 0 and eq_idx is None:
                    eq_idx = scan
                elif t.text == "@" and angle_depth == 0 and eq_idx is not None:
                    suffix_idx = scan
                    break
            scan += 1

        if eq_idx is None:
            # Already `inout x: T` (controlled port with no default).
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
            # Pure relay: `inout x: T? = null` -> `inout? x: T?`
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
            # Explicit local uncontrolled slot: `= <expr>` -> `= state(<expr>)`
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
                code, comp.body_open, comp.body_close, param_name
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
# Rule 2: `as [export] part` -> `@wire(headless::<Controller>::<Role>)`
# ---------------------------------------------------------------------------

def _scan_part_spec(code: Sequence[Token], pairs: dict[int, int], as_idx: int, limit: int) -> dict | None:
    """Parse `as [export] part <name> [= <inner>] [: Skin<...>]` starting at `as_idx`."""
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
        idx = _skip_angle_list(code, idx + 2)
    return {
        "as_idx": as_idx,
        "end_idx": idx,  # exclusive in `code`
        "exported": exported,
        "role": role_tok.text,
        "role_tok": role_tok,
        "inner": inner_tok.text if inner_tok else None,
        "has_skin": has_skin,
    }


def _node_header_has_wire(
    code: Sequence[Token],
    pairs: dict[int, int],
    as_idx: int,
    spec_end: int,
    body_open: int,
    body_close: int,
    expected_controller: str,
    expected_role: str,
) -> bool:
    """Check whether `@wire(headless::<Controller>::<Role>)` already exists on this node header."""
    target = f"headless::{expected_controller}::{expected_role}"

    def check_directive_at(at_idx: int) -> bool:
        if (
            at_idx + 2 < body_close
            and code[at_idx].kind == "PUNCT"
            and code[at_idx].text == "@"
            and code[at_idx + 1].kind == "IDENT"
            and code[at_idx + 1].text == "wire"
            and code[at_idx + 2].kind == "PUNCT"
            and code[at_idx + 2].text == "("
            and (at_idx + 2) in pairs
        ):
            segs, _ = _parse_qualified_path(code, at_idx + 3)
            if "::".join(segs) == target:
                return True
        return False

    # Scan backward across sibling node-header suffixes (e.g. `@visual_from(...)`, `@wire(...)`, `state_scope x`).
    scan = as_idx - 1
    while scan > body_open:
        t = code[scan]
        if t.kind == "PUNCT" and t.text == ")":
            # Find matching `(`.
            opener = None
            for k, v in pairs.items():
                if v == scan:
                    opener = k
                    break
            if opener is None:
                break
            # Check if preceded by `@directive`
            if opener >= 2 and code[opener - 2].kind == "PUNCT" and code[opener - 2].text == "@":
                if check_directive_at(opener - 2):
                    return True
                scan = opener - 3
                continue
            # Reached the node's own prop list `tag(...)` — check inline `@wire(...)` inside `(...)`!
            inner = opener + 1
            while inner < scan:
                if code[inner].kind == "PUNCT" and code[inner].text == "@":
                    if check_directive_at(inner):
                        return True
                if code[inner].kind == "PUNCT" and code[inner].text in ("(", "[", "{") and inner in pairs:
                    inner = pairs[inner] + 1
                else:
                    inner += 1
            break
        if t.kind == "IDENT" and scan > body_open and code[scan - 1].kind == "PUNCT" and code[scan - 1].text == "@":
            scan -= 2
            continue
        if t.kind == "IDENT" and scan > body_open and code[scan - 1].kind == "IDENT" and code[scan - 1].text == "state_scope":
            scan -= 2
            continue
        break

    # Scan forward across trailing node-header suffixes before `{` or next statement.
    fwd = spec_end
    while fwd < body_close:
        t = code[fwd]
        if t.kind == "PUNCT" and t.text == "@":
            if check_directive_at(fwd):
                return True
            fwd += 2
            if fwd < body_close and code[fwd].kind == "PUNCT" and code[fwd].text == "(" and fwd in pairs:
                fwd = pairs[fwd] + 1
            continue
        if t.kind == "IDENT" and t.text == "state_scope" and fwd + 1 < body_close and code[fwd + 1].kind == "IDENT":
            fwd += 2
            continue
        if t.kind == "IDENT" and t.text == "as":
            nxt = _scan_part_spec(code, pairs, fwd, body_close)
            if nxt is not None:
                fwd = nxt["end_idx"]
                continue
        break

    # Also check standalone `@wire(...)` inside the node body head (before children).
    if fwd < body_close and code[fwd].kind == "PUNCT" and code[fwd].text == "{" and fwd in pairs:
        inner = fwd + 1
        end_body = pairs[fwd]
        while inner < end_body:
            if code[inner].kind == "PUNCT" and code[inner].text == "@":
                if check_directive_at(inner):
                    return True
            if code[inner].kind == "PUNCT" and code[inner].text in ("(", "[", "{") and inner in pairs:
                inner = pairs[inner] + 1
            else:
                inner += 1

    return False


def _migrate_component_wires(
    src: str,
    all_tokens: Sequence[Token],
    code: Sequence[Token],
    pairs: dict[int, int],
    comp: ComponentSpan,
    wire_table: WireTable,
    edits: list[TextEdit],
    manual: list[ManualItem],
) -> None:
    is_two_seg_headless = len(comp.wraps_segments) == 2 and comp.wraps_segments[0] == "headless"
    ctrl = wire_table.by_name.get(comp.wraps_segments[1]) if is_two_seg_headless else None

    i = comp.body_open + 1
    while i < comp.body_close:
        tok = code[i]
        # Skip `consume ... as ...` (not a part spec).
        if tok.kind == "IDENT" and tok.text == "as":
            spec = _scan_part_spec(code, pairs, i, comp.body_close)
            if spec is not None:
                role_key = spec["role"]
                as_start = code[spec["as_idx"]].start
                spec_end_offset = code[spec["end_idx"] - 1].end
                line = _line_number(src, as_start)

                if ctrl is None:
                    if not spec["exported"] and role_key != "root":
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
                    i = spec["end_idx"]
                    continue

                role_info = ctrl.roles_by_key.get(role_key)

                if role_info is not None:
                    wire_expr = f"@wire(headless::{ctrl.name}::{role_info.nominal})"
                    already_wired = _node_header_has_wire(
                        code,
                        pairs,
                        spec["as_idx"],
                        spec["end_idx"],
                        comp.body_open,
                        comp.body_close,
                        ctrl.name,
                        role_info.nominal,
                    )
                    if not spec["exported"]:
                        if spec["inner"] is not None:
                            # Complex relay `as part <role> = <inner>`: do not guess or corrupt.
                            manual.append(
                                ManualItem(
                                    line=line,
                                    category="wire-part-relay",
                                    message=(
                                        f"component `{comp.name}` relays `as part {role_key} = {spec['inner']}` "
                                        f"for `headless::{ctrl.name}::{role_info.nominal}` — "
                                        "migrate target component with `wraps headless::"
                                        f"{ctrl.name}::{role_info.nominal}` or attach `{wire_expr}` manually"
                                    ),
                                )
                            )
                        elif spec["has_skin"]:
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
                    else:
                        # `as export part <role> ...` where `<role>` IS a known controller role:
                        # preserve visual `as export part` and attach `@wire(...)` unless present.
                        if not already_wired:
                            edits.append(
                                TextEdit(
                                    as_start,
                                    as_start,
                                    f"{wire_expr} ",
                                    "export-part-attach-wire",
                                )
                            )
                            if spec["inner"] is not None and spec["inner"] != role_key and spec["inner"] != "root":
                                manual.append(
                                    ManualItem(
                                        line=line,
                                        category="export-part-relay-verify",
                                        message=(
                                            f"component `{comp.name}` attached `{wire_expr}` alongside "
                                            f"`as export part {role_key} = {spec['inner']}`; verify whether "
                                            f"the inner component should wrap `headless::{ctrl.name}::{role_info.nominal}`"
                                        ),
                                    )
                                )
                elif not spec["exported"] and role_key != "root":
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
                i = spec["end_idx"]
                continue
        i += 1


# ---------------------------------------------------------------------------
# Rule 3: String headless enum props -> Prelude dot-members
# ---------------------------------------------------------------------------

def _is_native_or_wrapped_root(
    code: Sequence[Token],
    pairs: dict[int, int],
    comp: ComponentSpan,
    call_name_idx: int,
    wire_table: WireTable,
) -> bool:
    """True if node call at `call_name_idx` is a native controller tag or root of a wrapped component."""
    tag = code[call_name_idx].text
    # Direct headless controller tag (e.g. `tabs(...)`, `popover(...)`, `select(...)`, `command_palette(...)`).
    if tag in wire_table.by_tag or (tag == "button" and "base_button" in wire_table.by_tag):
        return True
    # Any node inside a `wraps headless::*` component? Only direct root node(s) of `ComponentBody`
    # receive headless controller props (e.g. `flow(...)` inside `TabsRoot wraps headless::Tabs`),
    # plus `CommandPaletteRoot` or nested native controls.
    if len(comp.wraps_segments) >= 2 and comp.wraps_segments[0] == "headless":
        # Check if `call_name_idx` is at depth 0 inside `comp.body_open..comp.body_close`
        # (including inside top-level `if`/`match` branches of ComponentBody).
        # More generally, any primitive layout/element node directly inside a `wraps headless::*`
        # component may carry the controller props (when at ComponentBody depth 0).
        depth = 0
        j = comp.body_open + 1
        while j < call_name_idx:
            t = code[j]
            if t.kind == "PUNCT" and t.text == "{":
                depth += 1
            elif t.kind == "PUNCT" and t.text == "}":
                depth = max(0, depth - 1)
            j += 1
        if depth == 0:
            return True
    return False


def _collect_enum_string_edits_in_expr(
    code: Sequence[Token],
    pairs: dict[int, int],
    start: int,
    end: int,
    allowed: frozenset[str],
    edits: list[TextEdit],
) -> None:
    """Convert string literals in output value positions of an enum prop expression."""
    if start >= end:
        return
    # Unwrap outer parentheses `(expr)`.
    while (
        code[start].kind == "PUNCT"
        and code[start].text == "("
        and pairs.get(start) == end - 1
    ):
        start += 1
        end -= 1
        if start >= end:
            return

    # Case 1: direct string literal `"horizontal"`.
    if end - start == 1:
        val = _decode_simple_string(code[start])
        if val is not None and val in allowed:
            edits.append(
                TextEdit(code[start].start, code[start].end, f".{val}", "string-enum-to-dot")
            )
        return

    # Case 2: `match <scrutinee> { pat => <arm_expr>, ... }`.
    if code[start].kind == "IDENT" and code[start].text == "match":
        # Find the `{` of the match arms.
        brace = start + 1
        while brace < end:
            if code[brace].kind == "PUNCT" and code[brace].text == "{" and brace in pairs:
                break
            if code[brace].kind == "PUNCT" and code[brace].text in ("(", "[") and brace in pairs:
                brace = pairs[brace] + 1
            else:
                brace += 1
        if brace < end and pairs.get(brace) == end - 1:
            for arm_start, arm_end in _split_top_level_commas(code, pairs, brace + 1, end - 1):
                # Find top-level `=>` inside the arm.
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
                    _collect_enum_string_edits_in_expr(
                        code, pairs, arrow + 1, arm_end, allowed, edits
                    )
        return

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
        _collect_enum_string_edits_in_expr(code, pairs, q_idx + 1, c_idx, allowed, edits)
        _collect_enum_string_edits_in_expr(code, pairs, c_idx + 1, end, allowed, edits)


def _find_node_calls_in_component(
    code: Sequence[Token],
    pairs: dict[int, int],
    comp: ComponentSpan,
) -> list[tuple[int, int, int]]:
    """Return `(tag_idx, lparen_idx, rparen_idx)` for retained node calls with `(...)`."""
    non_node_heads = {
        "if", "else", "match", "for", "when", "slot", "fill", "on", "emit", "set",
        "let", "state", "computed", "out", "event", "provide", "consume",
        "choreography", "state_scope", "export", "override", "command_context",
        "as", "part", "key", "in",
    }
    expr_intro_keywords = {
        "let", "in", "key", "when", "if", "match", "else", "provide", "consume",
        "state", "computed", "out", "emit", "set", "return",
    }
    expr_operators = {
        ":", "=", "=>", "->", "(", "[", ",", "?", "??", "||", "&&",
        "==", "!=", "<", "<=", ">", ">=", "+", "-", "*", "/", "%", "!",
        "<=>", "<=>?", ":=", "...", ".", "::", "&", "$",
    }
    calls: list[tuple[int, int, int]] = []
    i = comp.body_open + 1
    prev_was_part_spec = False
    while i < comp.body_close:
        tok = code[i]
        # Skip `@directive(...)` payloads so directive args are never mistaken for node calls.
        if tok.kind == "PUNCT" and tok.text == "@":
            prev_was_part_spec = False
            i += 2
            if i < comp.body_close and code[i].kind == "PUNCT" and code[i].text == "(" and i in pairs:
                i = pairs[i] + 1
            continue
        # Skip `as [export] part ... [: Skin<...>]` so `>` of `Skin<...>` never masks the next node.
        if tok.kind == "IDENT" and tok.text == "as":
            spec = _scan_part_spec(code, pairs, i, comp.body_close)
            if spec is not None:
                prev_was_part_spec = True
                i = spec["end_idx"]
                continue
        # Skip `emit action(...)`, `slot name(...)`, `fill name(...)`, `on event(...)`, `event name(...)`.
        if tok.kind == "IDENT" and tok.text in ("emit", "slot", "fill", "on", "event", "choreography"):
            prev_was_part_spec = False
            i += 1
            if i < comp.body_close and code[i].kind == "IDENT":
                _, i = _parse_qualified_path(code, i)
            if i < comp.body_close and code[i].kind == "PUNCT" and code[i].text == "(" and i in pairs:
                i = pairs[i] + 1
            continue
        if tok.kind == "IDENT" and tok.text not in non_node_heads:
            prev = code[i - 1] if i > comp.body_open else None
            # Check if this starts a node call: `tag [::Sub] [::<T>] [&handle] (...)`
            j = i + 1
            while j + 1 < comp.body_close and code[j].kind == "PUNCT" and code[j].text == "::":
                if code[j + 1].kind == "IDENT":
                    j += 2
                elif code[j + 1].kind == "PUNCT" and code[j + 1].text == "<":
                    j = _skip_angle_list(code, j + 1)
                else:
                    break
            if (
                j + 1 < comp.body_close
                and code[j].kind == "PUNCT"
                and code[j].text == "&"
                and code[j + 1].kind == "IDENT"
            ):
                j += 2
            if j < comp.body_close and code[j].kind == "PUNCT" and code[j].text == "(" and j in pairs:
                is_expr_ctx = not prev_was_part_spec and prev is not None and (
                    (prev.kind == "PUNCT" and prev.text in expr_operators)
                    or (prev.kind == "IDENT" and prev.text in expr_intro_keywords)
                )
                if not is_expr_ctx:
                    calls.append((i, j, pairs[j]))
                    prev_was_part_spec = False
                    i = pairs[j] + 1
                    continue
        prev_was_part_spec = False
        i += 1
    return calls


def _migrate_component_enum_props(
    code: Sequence[Token],
    pairs: dict[int, int],
    comp: ComponentSpan,
    wire_table: WireTable,
    edits: list[TextEdit],
) -> None:
    calls = _find_node_calls_in_component(code, pairs, comp)
    for tag_idx, lparen, rparen in calls:
        if not _is_native_or_wrapped_root(code, pairs, comp, tag_idx, wire_table):
            continue
        for a_start, a_end in _split_top_level_commas(code, pairs, lparen + 1, rparen):
            if (
                a_end - a_start >= 3
                and code[a_start].kind == "IDENT"
                and code[a_start + 1].kind == "PUNCT"
                and code[a_start + 1].text == ":"
            ):
                prop_name = code[a_start].text
                allowed = wire_table.enum_props.get(prop_name)
                if allowed is not None:
                    _collect_enum_string_edits_in_expr(
                        code, pairs, a_start + 2, a_end, allowed, edits
                    )


# ---------------------------------------------------------------------------
# Rule 4: Optional `--clean-defaults`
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

    # Never remove if comments exist around or inside the argument.
    if _has_comment_in_range(all_tokens, tok_start, tok_end):
        return None

    # Check if there is a trailing comma right after this argument.
    has_trailing_comma = (
        a_end < rparen and code[a_end].kind == "PUNCT" and code[a_end].text == ","
    )
    is_multiline = "\n" in src[code[lparen].start:code[rparen].end]

    if is_multiline:
        # Remove the entire line if this argument occupies its own line cleanly.
        line_start = src.rfind("\n", 0, tok_start)
        line_start = 0 if line_start < 0 else line_start + 1
        end_offset = code[a_end].end if has_trailing_comma else tok_end
        # Check whether only whitespace precedes `tok_start` on its line and only whitespace + newline follows.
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

    # Single-line (or inline) argument removal:
    if arg_pos + 1 < len(args) and has_trailing_comma:
        # Remove `arg, ` up to the start of the next argument.
        next_start = code[args[arg_pos + 1][0]].start
        if not _has_comment_in_range(all_tokens, tok_start, next_start):
            return (tok_start, next_start)
    elif arg_pos > 0:
        # Last argument: remove from end of previous argument (including `, `) through `tok_end` (and optional trailing comma).
        prev_end = code[args[arg_pos - 1][1] - 1].end
        rm_end = code[a_end].end if has_trailing_comma else tok_end
        if not _has_comment_in_range(all_tokens, prev_end, rm_end):
            return (prev_end, rm_end)
    else:
        # Only argument in `(...)`.
        rm_end = code[a_end].end if has_trailing_comma else tok_end
        if not _has_comment_in_range(all_tokens, tok_start, rm_end):
            return (tok_start, rm_end)
    return None


def _clean_component_defaults(
    src: str,
    all_tokens: Sequence[Token],
    code: Sequence[Token],
    pairs: dict[int, int],
    comp: ComponentSpan,
    edits: list[TextEdit],
) -> None:
    calls = _find_node_calls_in_component(code, pairs, comp)
    for tag_idx, lparen, rparen in calls:
        tag = code[tag_idx].text
        if tag not in ("text", "rich_text", "icon"):
            continue
        args = _split_top_level_commas(code, pairs, lparen + 1, rparen)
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
                    span = _removal_span_for_arg(src, all_tokens, code, lparen, rparen, args, idx)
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
                    src, all_tokens, code, lparen, rparen, args, decorative_idx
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
        _migrate_component_params(src, all_tokens, code, pairs, comp, wire_table, edits, manual)
        _migrate_component_wires(src, all_tokens, code, pairs, comp, wire_table, edits, manual)
        _migrate_component_enum_props(code, pairs, comp, wire_table, edits)
        if clean_defaults:
            _clean_component_defaults(src, all_tokens, code, pairs, comp, edits)

    migrated, counts = _apply_edits(src, edits)
    # Collapse `inout-relay` + `inout-relay-strip-null` into one logical count per param.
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
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    wire_table = load_wire_table(args.wire_table, args.schema)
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

        src = file_path.read_text(encoding="utf-8")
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
                file_path.write_text(result.migrated, encoding="utf-8", newline="")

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
