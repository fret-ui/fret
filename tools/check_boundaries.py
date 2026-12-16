#!/usr/bin/env python3
"""Enforce Fret crate layering, runtime boundaries, and official library and shader exports.

Following Goodhart's Law (ADR-0002 / ADR-0022), Fret enforces explicit responsibility boundaries
and allowlisted manifests rather than arbitrary numeric count caps on crates, controls, or shaders.
New workspace crates or universal renderer shader modules are welcome whenever responsibility and
measurable cost justify them — register their edges or manifest entries below.
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from bisect import bisect_right
from collections.abc import Callable, Iterator
from pathlib import Path, PureWindowsPath

ROOT = Path(__file__).resolve().parent.parent

OFFICIAL_LIBRARY_FACADES = (
    (
        "registries/fret-ui-app/fret.toml",
        "kits/fret-ui-assets/assets/fret-ui-app/fret.toml",
        {
            ".": "src/index.fret",
            "./core": "src/core.fret",
            "./themes": "src/themes.fret",
            "./gallery": "src/gallery.fret",
        },
    ),
    (
        "registries/fret-ui-studio/fret.toml",
        "kits/fret-ui-assets/assets/fret-ui-studio/fret.toml",
        {
            ".": "src/index.fret",
            "./themes": "src/themes.fret",
            "./gallery": "src/gallery.fret",
        },
    ),
    (
        "registries/fret-ui-game/fret.toml",
        "kits/fret-ui-assets/assets/fret-ui-game/fret.toml",
        {
            ".": "src/index.fret",
            "./themes": "src/themes.fret",
            "./tokens": "src/tokens.fret",
        },
    ),
    (
        "registries/fret-ui-icons/fret.toml",
        "kits/fret-ui-assets/assets/fret-ui-icons/fret.toml",
        {".": "src/index.fret"},
    ),
    (
        "registries/recipes/hud/fret.toml",
        "kits/fret-ui-assets/assets/fret-ui-hud/fret.toml",
        {".": "src/index.fret"},
    ),
)

LEGACY_SOURCE_ROOTS = (
    "crates", "kits", "ffi", "bridges", "docs", "tools", "registries", "examples",
    "site", "benches", "editors", "fuzz", ".agents",
)
V1_DSL_ROOTS = (
    "registries",
    "examples",
    "site/demos",
    "kits/fret-ui-assets/assets",
    "crates/fret-host/src/session",
    "crates/fret-host/examples",
    "tools/packaged_smoke",
)
TAFFY_SCAN_ROOTS = (
    "crates", "kits", "ffi", "bridges", "benches", "examples", "site/wasm-demos", "fuzz",
)
MODULE_PATH_ROOTS = ("crates", "kits", "bridges", "ffi", "examples", "fuzz")
SOURCE_SKIP_DIRS = {".git", "dist", "node_modules", "pkg", "repo-ref", "target"}

# Match Cargo's terminal transport diagnostics, including causes from curl and Git.
CARGO_NETWORK_ERROR = re.compile(
    r"^[ \t]*(?:(?:fatal: unable to access '[^'\n]*'|error):[ \t]*)?(?:\[\d+\][ \t]*)?"
    r"(?:"
    r"(?:could not|couldn't) resolve (?:host(?: ?name)?|proxy)\b|"
    r"(?:could not|couldn't|failed to) connect\b|failed to lookup address information\b|"
    r"network is unreachable\b|connection (?:timed out|reset|refused)\b|"
    r"timeout was reached\b|operation timed out\b|ssl connect error\b|"
    r"(?:failed to get successful HTTP response from [^\n]*|failed to receive HTTP 200 response:)"
    r"[ \t]*got (?:408|429|500|502|503|504)\b"
    r")",
    re.IGNORECASE | re.MULTILINE,
)


class CargoQueries:
    def __init__(self) -> None:
        self.offline = os.environ.get("CARGO_NET_OFFLINE", "").lower() == "true"

    def output(self, subcommand: str, *arguments: str) -> str:
        command = ["cargo", subcommand, "--color", "never", *arguments]
        if self.offline:
            command.insert(2, "--offline")
        result = subprocess.run(command, cwd=ROOT, text=True, capture_output=True)
        if result.stderr:
            sys.stderr.write(result.stderr)
        if result.returncode and not self.offline and CARGO_NETWORK_ERROR.search(result.stderr):
            self.offline = True
            print("Cargo network request failed. Retrying boundary queries offline.", file=sys.stderr)
            return self.output(subcommand, *arguments)
        result.check_returncode()
        return result.stdout


ALLOWED_INTERNAL_DEPS: dict[str, set[str]] = {
    "fret-syntax": set(),
    "fret-loader": set(),
    "fret-compiler": {"fret-loader", "fret-syntax"},
    "fret-render": set(),
    "fret-core": {"fret-render"},
    "fret-cpu": {"fret-render"},
    "fret-data": {"fret-core", "fret-render", "fret-loader", "fret-syntax", "fret-compiler"},
    "fret-base": {"fret-core", "fret-data", "fret-render"},
    "fret-canvas": {"fret-render", "fret-core"},
    "fret-inspector": {"fret-base", "fret-canvas", "fret-core", "fret-data", "fret-render"},
    "fret-devtools": {"fret-base", "fret-canvas", "fret-core", "fret-data", "fret-render"},
    "fret-wgpu": {"fret-render"},
    "fret-a11y": {"fret-core", "fret-render"},
    "fret-driver": {"fret-base", "fret-core", "fret-cpu", "fret-data", "fret-render", "fret-wgpu"},
    "fret-host": {
        "fret-a11y",
        "fret-base",
        "fret-core",
        "fret-cpu",
        "fret-data",
        "fret-devtools",
        "fret-dockspace",
        "fret-driver",
        "fret-render",
        "fret-wgpu",
    },
}

KIT_DEPS: dict[str, set[str]] = {
    "fret-bindgen": {"fret-data"},
    "fret-cli": {
        "fret-a11y", "fret-base", "fret-bindgen", "fret-core", "fret-cpu", "fret-data",
        "fret-render", "fret-tooling", "fret-ui-assets", "fret-wgpu",
    },
    "fret-datetime": {"fret-base", "fret-core", "fret-data", "fret-render"},
    "fret-derive": set(),
    "fret-dockspace": {"fret-base", "fret-core", "fret-data", "fret-render"},
    "fret-fluent": {"fret-core", "fret-data"},
    "fret-game": {"fret-base", "fret-canvas", "fret-core", "fret-data", "fret-render"},
    "fret-graph": {"fret-base", "fret-canvas", "fret-core", "fret-data", "fret-render"},
    "fret-grid": {"fret-base", "fret-core", "fret-data", "fret-render"},
    "fret-lsp": {
        "fret-base", "fret-bindgen", "fret-data", "fret-devtools", "fret-grid",
        "fret-inspector", "fret-syntax", "fret-table", "fret-tooling", "fret-ui-assets",
    },
    "fret-table": {"fret-base", "fret-core", "fret-data"},
    "fret-test": {
        "fret-a11y", "fret-base", "fret-core", "fret-cpu", "fret-data", "fret-render", "fret-tooling", "fret-wgpu",
    },
    "fret-timeline": {"fret-base", "fret-canvas", "fret-core", "fret-data", "fret-render"},
    "fret-timeline-test-fixtures": {
        "fret-base", "fret-canvas", "fret-core", "fret-data", "fret-render", "fret-test", "fret-timeline",
    },
    "fret-tooling": {
        "fret-base", "fret-compiler", "fret-core", "fret-data", "fret-datetime", "fret-devtools", "fret-grid",
        "fret-inspector", "fret-render", "fret-syntax", "fret-table",
    },
    "fret-ui-assets": {"fret-base", "fret-data", "fret-syntax"},
}

PROC_MACRO_DEPS = {"syn", "quote", "proc-macro2"}
HOST_DEPS = {
    "winit", "wgpu", "accesskit", "accesskit_winit", "accesskit_xplat", "notify", "arboard", "zbus",
    "x11rb", "objc2", "objc2-app-kit", "windows", "windows-sys", "windows-registry",
    "wl-clipboard-rs", "clipboard-win", "wasm-bindgen", "web-sys", "softbuffer", "fonttide",
}

HOSTLESS_RUNTIME = {
    "fret-syntax",
    "fret-loader",
    "fret-compiler",
    "fret-render", "fret-core", "fret-cpu", "fret-data", "fret-dockspace", "fret-base", "fret-canvas",
    "fret-inspector", "fret-devtools", "fret-datetime", "fret-fluent", "fret-game", "fret-graph",
    "fret-grid", "fret-table", "fret-timeline",
}
HOSTLESS = HOSTLESS_RUNTIME | {"fret-tooling", "fret-ui-assets", "fret-lsp"}
RUNTIME_SOURCE_CRATES = HOSTLESS_RUNTIME | {"fret-driver", "fret-wgpu"}
DRIVER_FORBIDDEN_FAMILIES = {"winit", "accesskit"}

FORBIDDEN_EXTERNAL_DEPS: dict[str, set[str]] = {
    "fret-loader": {"wgpu", "winit", "accesskit", "taffy", "parley"} | PROC_MACRO_DEPS,
    "fret-compiler": {"wgpu", "winit", "accesskit", "taffy", "parley"} | PROC_MACRO_DEPS,
    "fret-render": {"wgpu", "winit", "accesskit", "taffy", "parley"} | PROC_MACRO_DEPS,
    "fret-core": {"wgpu", "winit", "accesskit"} | PROC_MACRO_DEPS,
    "fret-cpu": {"wgpu", "winit", "accesskit", "taffy", "parley"} | PROC_MACRO_DEPS,
    "fret-data": {"wgpu", "winit", "accesskit"} | PROC_MACRO_DEPS,
    "fret-base": {"wgpu", "winit", "accesskit"} | PROC_MACRO_DEPS,
    "fret-canvas": {"wgpu", "winit", "accesskit", "taffy", "parley"} | PROC_MACRO_DEPS,
    "fret-inspector": {"wgpu", "winit", "accesskit"} | PROC_MACRO_DEPS,
    "fret-devtools": {"wgpu", "winit", "accesskit"} | PROC_MACRO_DEPS,
    "fret-tooling": {"png", "tower-lsp", "tower-lsp-server"},
    "fret-wgpu": {"winit", "accesskit", "taffy", "parley"} | PROC_MACRO_DEPS,
    "fret-a11y": {"wgpu", "winit", "notify", "taffy", "parley"} | PROC_MACRO_DEPS,
    "fret-host": set(PROC_MACRO_DEPS),
}

ALLOWED_EXTERNAL_DEPS = {
    "fret-syntax": set(),
    "fret-loader": set(),
    "fret-compiler": {"rustc-hash", "serde", "toml"},
    "fret-a11y": {"accesskit"},
    "fret-base": {"bitflags", "rustc-hash", "slotmap", "smallvec", "smol_str", "unicode-segmentation"},
    "fret-bindgen": {"syn", "quote", "thiserror"},
    "fret-canvas": set(),
    "fret-cpu": {"rustc-hash", "smallvec", "swash"},
    "fret-dockspace": {"dockspace", "dockspace_chrome", "serde", "thiserror"},
    "fret-driver": {"pollster", "raw-window-handle", "thiserror", "web-time", "wgpu"},
    "fret-graph": {"jellyflow", "rustc-hash", "smallvec", "smol_str", "thiserror"},
    "fret-lsp": {"dunce", "serde_json", "tempfile", "tokio", "tower-lsp-server"},
    "fret-table": {"gridloom-core", "serde", "thiserror"},
    "fret-tooling": {"serde", "serde_json", "sha2", "thiserror", "toml"},
    "fret-wgpu": {"bytemuck", "etagere", "png", "pollster", "rustc-hash", "swash", "thiserror", "vello_gpu", "wgpu"},
}

FEATURE_FREE_HEADLESS_DEPS = {"fret-graph": "jellyflow", "fret-table": "gridloom-core"}

DOCKSPACE_OWNERS = {Path("crates/fret-host/Cargo.toml"), Path("kits/fret-dockspace/Cargo.toml")}
BANNED_PACKAGES = {"chrono", "fret-dock"}
MINIMAL_ROOTS = {
    "fret-syntax", "fret-loader", "fret-core", "fret-data", "fret-base", "fret-render", "fret-cpu",
    "fret-dockspace", "fret-datetime", "fret-game", "fret-graph", "fret-timeline",
}
CI_TARGETS = (
    "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc", "aarch64-apple-darwin", "wasm32-unknown-unknown",
)
COMPILER_FREE_ROOTS = {
    "Cargo.toml": {"fret-data", "fret-base", "fret-driver", "fret-devtools", "fret-inspector"},
    "kits/Cargo.toml": {
        "fret-fluent", "fret-dockspace", "fret-grid", "fret-table", "fret-datetime", "fret-game",
        "fret-graph", "fret-timeline", "fret-ui-assets",
    },
    "ffi/fret-ffi/Cargo.toml": {"fret-ffi"},
}
COMPILER_DEPS = {"fret-compiler", "fret-syntax", "toml"}
ENGINE_FAMILIES = {"bevy", "godot", "gdnative"}
LSP_FORBIDDEN = {"winit", "fret-host", "fret-driver", "fret-wgpu", "fret-cpu", "fret-a11y"}
LSP_FORBIDDEN_FAMILIES = {"wgpu", "accesskit"}
MINIMAL_FORBIDDEN = {
    "fret-host", "fret-driver", "fret-wgpu", "fret-a11y", "softbuffer", "raw-window-handle",
    "naga", "ash", "metal", "objc2-app-kit", "objc2-ui-kit", "objc2-metal", "glow",
    "arboard", "clipboard-win", "wl-clipboard-rs", "notify", "zbus", "fonttide",
}
MINIMAL_FORBIDDEN_FAMILIES = ENGINE_FAMILIES | LSP_FORBIDDEN_FAMILIES | {
    "winit", "vello", "glutin", "sdl2", "sdl3", "x11", "x11rb", "wayland", "smithay-client-toolkit",
}

# Explicit allowlisted built-in WGSL manifest for crates/fret-wgpu (ADR-0002 / ADR-0022).
# Every entry must be a static, universal renderer primitive with zero permutation explosion.
BUILTIN_WGSL_MANIFEST: set[str] = {
    "src/shaders/external_texture.wgsl",
    "src/shaders/glyph.wgsl",
    "src/shaders/sdf_quad.wgsl",
    "src/shaders/sprite.wgsl",
    "src/shaders/vello_resolve.wgsl",
}

# Keep literals as single tokens so their contents and delimiters never become code.
RUST_TOKEN = re.compile(
    r'(?P<line>//[^\n]*)|(?P<block>/\*)|(?P<raw>(?:br|cr|r)(?P<hashes>\#*)")'
    r'|[bc]?"(?:\\[\s\S]|[^"\\])*"'
    r"|b?'(?:\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|.)|[^'\\\n])'"
    r"|(?:r\#)?(?:[^\W\d]|_)\w*|::|\S"
)
BLOCK_COMMENT = re.compile(r"/\*|\*/")
RUNTIME_API = re.compile(r"\b(?:Instant|SystemTime|fs)\b")


def rust_tokens(source: str) -> Iterator[tuple[str, int]]:
    position = 0
    while (match := RUST_TOKEN.search(source, position)) is not None:
        position = match.end()
        if match.lastgroup == "line":
            continue
        if match.lastgroup == "block":
            depth = 1
            for delimiter in BLOCK_COMMENT.finditer(source, position):
                depth += 1 if delimiter[0] == "/*" else -1
                if depth == 0:
                    position = delimiter.end()
                    break
            else:
                return
            continue
        if match.lastgroup == "raw":
            end = '"' + match["hashes"]
            start = source.find(end, position)
            if start < 0:
                return
            position = start + len(end)
        token = source[match.start():position]
        yield (token if match.lastgroup == "raw" else token.removeprefix("r#")), match.start()


def rust_groups(tokens: list[str]) -> dict[int, int]:
    groups = {}
    stack = []
    opening = {"}": "{", "]": "[", ")": "("}
    for index, token in enumerate(tokens):
        if token in opening.values():
            stack.append(index)
        elif token in opening and stack and tokens[stack[-1]] == opening[token]:
            groups[stack.pop()] = index
    return groups


def production_cfg(tokens: list[str]) -> bool | None:
    """Evaluate a cfg predicate with test=false and all platform/feature values unknown."""
    if tokens == ["test"]:
        return False
    if len(tokens) < 3 or tokens[1] != "(" or tokens[-1] != ")":
        return None
    depth = 0
    start = 2
    values = []
    for index in range(start, len(tokens) - 1):
        token = tokens[index]
        if token == "," and depth == 0:
            values.append(production_cfg(tokens[start:index]))
            start = index + 1
        depth += (token == "(") - (token == ")")
    if start < len(tokens) - 1:
        values.append(production_cfg(tokens[start:-1]))
    match tokens[0]:
        case "all":
            return False if False in values else True if None not in values else None
        case "any":
            return True if True in values else False if None not in values else None
        case "not" if len(values) == 1 and values[0] is not None:
            return not values[0]
    return None


HARDENED_SEAM_STRUCTS = {
    "crates/fret-core/src/input/mod.rs": ("DispatchOptions", "InputResponse"),
    "crates/fret-core/src/input/gamepad.rs": ("AxisSettings",),
    "crates/fret-render/src/visual.rs": ("QuadDecoration",),
    "crates/fret-loader/src/admission.rs": ("MountProfile",),
    "crates/fret-compiler/src/lib.rs": ("CompileOptions", "CompileOutput"),
    "crates/fret-data/src/runtime/mount.rs": ("BundleMountOptions",),
    "crates/fret-data/src/environment.rs": ("SurfaceEnvironment",),
    "crates/fret-data/src/blueprint/diagnostics.rs": ("BlueprintError",),
    "crates/fret-driver/src/surface/swapchain.rs": ("GpuOptions", "SwapchainPolicy"),
    "crates/fret-driver/src/surface/gpu.rs": ("SharedGpuConfig",),
    "crates/fret-wgpu/src/vello_layer.rs": ("VelloLayerOptions",),
    "crates/fret-wgpu/src/renderer/resources.rs": ("TextureSamplerDesc",),
    "crates/fret-wgpu/src/renderer/mod.rs": ("MaterialDesc",),
    "crates/fret-host/src/shell/mod.rs": ("FrameRequests", "HostConfig"),
    "crates/fret-host/src/hot_reload/fs.rs": ("AssetChanges",),
    "kits/fret-bindgen/src/lib.rs": ("Options",),
    "kits/fret-grid/src/lib.rs": ("GridOptions",),
}


def check_hardened_seams(sources: dict[Path, str], errors: list[str]) -> None:
    for path, names in HARDENED_SEAM_STRUCTS.items():
        source = sources.get(ROOT / path, "")
        lexed = list(rust_tokens(source))
        tokens = [token for token, _ in lexed]
        group_starts = {end: start for start, end in rust_groups(tokens).items()}
        found = set()
        for index in range(len(tokens) - 2):
            if tokens[index:index + 2] != ["pub", "struct"] or tokens[index + 2] not in names:
                continue
            name = tokens[index + 2]
            found.add(name)
            attribute_end = index - 1
            marked = False
            while attribute_end >= 0 and tokens[attribute_end] == "]":
                start = group_starts.get(attribute_end, 0)
                if start == 0 or tokens[start - 1] != "#":
                    break
                if tokens[start + 1:attribute_end] == ["non_exhaustive"]:
                    marked = True
                    break
                attribute_end = start - 2
            if not marked:
                line = source.count("\n", 0, lexed[index][1]) + 1
                errors.append(f"{path}:{line}: {name} must carry #[non_exhaustive]")
        for name in names:
            if name not in found:
                errors.append(f"{path}: missing hardened public struct {name}")


PRIVATE_API_DEPENDENCIES = {"notify", "slotmap"}


def rust_decl_end(tokens: list[str], groups: dict[int, int], start: int, stops: set[str]) -> int:
    """Find an item delimiter outside Rust token groups and generic arguments."""
    angles = 0
    index = start
    while index < len(tokens):
        token = tokens[index]
        if angles == 0 and token in stops:
            break
        if token == "<":
            angles += 1
        elif token == ">" and angles and tokens[index - 1] != "-":
            angles -= 1
        index = groups.get(index, index) + 1
    return index


RUST_PRELUDE_TYPES = frozenset({
    "Option", "Some", "None", "Result", "Ok", "Err", "Box", "Vec", "String", "ToOwned",
    "ToString", "Send", "Sync", "Sized", "Copy", "Clone", "Default", "Debug", "Display",
    "Drop", "Fn", "FnMut", "FnOnce", "From", "Into", "TryFrom", "TryInto", "AsRef", "AsMut",
    "Iterator", "IntoIterator", "ExactSizeIterator", "DoubleEndedIterator", "Extend",
    "FromIterator", "PartialEq", "Eq", "PartialOrd", "Ord", "Hash", "Unpin", "Self", "Arc",
    "Rc", "Cow", "Pin", "PhantomData", "Future", "IntoFuture", "Write", "Read", "Path",
    "PathBuf", "Duration", "Instant", "BTreeMap", "BTreeSet", "HashMap", "HashSet", "VecDeque",
})


def parse_use_into(
    tokens: list[str],
    groups: dict[int, int],
    start: int,
    end: int,
    aliases: dict[str, tuple[str, bool]],
    globs: set[str],
) -> bool:
    """Resolve one `use` tree into scope-local aliases and glob dependencies. Returns True if anything changed."""
    changed = False

    def visit(seg_start: int, seg_end: int, dependency: str | None = None, leaf: str = "") -> None:
        nonlocal changed
        parts = tokens[seg_start:seg_end]
        if not parts:
            return
        if parts[0] == "::":
            seg_start += 1
            parts = parts[1:]
        if not parts:
            return
        if parts[0] == "{":
            index = seg_start + 1
            while index < seg_end - 1:
                stop = rust_decl_end(tokens, groups, index, {",", "}"})
                visit(index, stop, dependency, leaf)
                index = stop + 1
        elif parts[1:2] == ["::"]:
            name = parts[0]
            origin = dependency
            if origin is None:
                if name in PRIVATE_API_DEPENDENCIES:
                    origin = name
                elif name in aliases and aliases[name][1]:
                    origin = aliases[name][0]
            if origin is not None:
                visit(seg_start + 2, seg_end, origin, name)
        elif dependency is not None or parts[0] in PRIVATE_API_DEPENDENCIES or (
            parts[0] in aliases and aliases[parts[0]][1]
        ):
            head = parts[0]
            if head == "*":
                if dependency is not None and dependency not in globs:
                    globs.add(dependency)
                    changed = True
                return
            origin = dependency
            is_module = False
            if origin is None:
                if head in PRIVATE_API_DEPENDENCIES:
                    origin = head
                    is_module = True
                else:
                    origin, is_module = aliases[head]
            else:
                is_module = head == "self" and leaf == origin
            name = head if head != "self" else leaf
            alias = parts[-1] if parts[1:2] == ["as"] else name
            if alias not in {"_", "*"}:
                entry = (origin, is_module)
                if aliases.get(alias) != entry:
                    aliases[alias] = entry
                    changed = True

    visit(start, end)
    return changed


def public_dependency_uses(source: str) -> Iterator[tuple[int, str]]:
    """Scan public declarations and re-exports per lexical scope without inspecting bodies or private fields."""
    lexed = list(rust_tokens(source))
    tokens = [token for token, _ in lexed]
    groups = rust_groups(tokens)
    hits: list[tuple[int, str]] = []

    def is_public_vis(index: int) -> tuple[bool, int]:
        if tokens[index] != "pub":
            return False, index
        if tokens[index + 1:index + 2] == ["("]:
            if tokens[index + 2:index + 3] in (["crate"], ["in"], ["self"], ["super"]):
                return False, groups.get(index + 1, index + 1) + 1
            return True, groups.get(index + 1, index + 1) + 1
        return True, index + 1

    def collect_scope_items(start: int, end: int) -> tuple[list[tuple[int, int]], set[str]]:
        uses: list[tuple[int, int]] = []
        local_types: set[str] = set()
        index = start
        while index < end:
            tok = tokens[index]
            if tok == "#" and tokens[index + 1:index + 2] in (["["], ["!"]):
                bracket = index + 1 if tokens[index + 1] == "[" else index + 2
                index = groups.get(bracket, bracket) + 1
                continue
            head = index
            if tok == "pub":
                _, head = is_public_vis(index)
            if head >= end:
                break
            kind = tokens[head]
            if kind == "use":
                stop = rust_decl_end(tokens, groups, head + 1, {";", "}"})
                uses.append((head + 1, stop))
                index = stop + 1
                continue
            if kind in {"struct", "enum", "trait", "type", "union"} and head + 1 < end:
                local_types.add(tokens[head + 1])
            if kind in {"mod", "fn", "struct", "enum", "trait", "union", "impl"}:
                stop = rust_decl_end(tokens, groups, head, {";", "{"})
                if stop < end and tokens[stop] == "{" and stop in groups:
                    index = groups[stop] + 1
                else:
                    index = stop + 1
                continue
            if index in groups:
                index = groups[index] + 1
            else:
                index += 1
        return uses, local_types

    def scan_scope(
        start: int,
        end: int,
        inherited_aliases: dict[str, tuple[str, bool]],
        inherited_globs: set[str],
    ) -> None:
        aliases = dict(inherited_aliases)
        globs = set(inherited_globs)
        uses, local_types = collect_scope_items(start, end)
        for _ in range(len(uses) + 1):
            changed = False
            for u_start, u_end in uses:
                if parse_use_into(tokens, groups, u_start, u_end, aliases, globs):
                    changed = True
            if not changed:
                break

        def referenced(r_start: int, r_end: int, reexport: bool, skip_decl_name: bool) -> set[str]:
            found = set()
            generic_params: set[str] = set()
            if skip_decl_name:
                # Collect generic type params declared on the item so glob imports don't misattribute T/U/etc.
                angle_depth = 0
                for i in range(r_start, r_end):
                    if tokens[i] == "<":
                        angle_depth += 1
                    elif tokens[i] == ">" and angle_depth and tokens[i - 1] != "-":
                        angle_depth -= 1
                    elif angle_depth == 1 and tokens[i].isidentifier() and tokens[i][0].isupper():
                        if tokens[i - 1] in {"<", ","}:
                            generic_params.add(tokens[i])
            for idx in range(r_start, r_end):
                name = tokens[idx]
                if name in aliases:
                    dependency, module = aliases[name]
                    if dependency in PRIVATE_API_DEPENDENCIES and (
                        reexport or not module or tokens[idx + 1:idx + 2] == ["::"]
                    ):
                        found.add(dependency)
                    continue
                if name in PRIVATE_API_DEPENDENCIES and (
                    reexport or tokens[idx + 1:idx + 2] == ["::"]
                ):
                    found.add(name)
                    continue
                if (
                    globs
                    and not reexport
                    and idx > r_start + (1 if skip_decl_name else 0)
                    and name.isidentifier()
                    and name[0].isupper()
                    and name not in RUST_PRELUDE_TYPES
                    and name not in local_types
                    and name not in generic_params
                    and tokens[idx - 1:idx] != ["::"]
                    and tokens[idx + 1:idx + 2] != ["::"]
                ):
                    found.update(globs)
            return found

        def declaration(d_start: int) -> tuple[int, set[str]]:
            kind = tokens[d_start]
            reexport = kind == "use" or tokens[d_start:d_start + 2] == ["extern", "crate"]
            stops = {";", "}"} if reexport else {"{", "}", ";", ",", ")"}
            if kind in {"struct", "union"}:
                stops.add("(")  # Tuple fields have their own visibility.
            if kind in {"const", "static"} and tokens[d_start + 1:d_start + 2] != ["fn"]:
                stops.add("=")
            d_end = rust_decl_end(tokens, groups, d_start, stops)
            skip_name = kind in {"struct", "enum", "trait", "type", "union", "fn", "const", "static", "mod"}
            found = referenced(d_start, d_end, reexport, skip_name)
            if d_end in groups and kind == "enum":
                found.update(referenced(d_end + 1, groups[d_end], False, False))
            if d_end in groups and kind == "trait":
                t_idx = d_end + 1
                while t_idx < groups[d_end]:
                    if tokens[t_idx] in {"fn", "type", "const"}:
                        t_idx, dependencies = declaration(t_idx)
                        found.update(dependencies)
                    t_idx = groups.get(t_idx, t_idx) + 1
            return d_end, found

        index = start
        while index < end:
            tok = tokens[index]
            if tok == "#" and tokens[index + 1:index + 2] in (["["], ["!"]):
                bracket = index + 1 if tokens[index + 1] == "[" else index + 2
                index = groups.get(bracket, bracket) + 1
                continue
            is_pub, head = is_public_vis(index)
            if head >= end:
                break
            kind = tokens[head]
            if kind == "mod":
                stop = rust_decl_end(tokens, groups, head, {";", "{"})
                if stop < end and tokens[stop] == "{" and stop in groups:
                    # Inline `mod name { ... }` starts a fresh Rust module scope (no inherited imports).
                    scan_scope(stop + 1, groups[stop], {}, set())
                    index = groups[stop] + 1
                else:
                    index = stop + 1
                continue
            if is_pub:
                d_end, dependencies = declaration(head)
                for dependency in sorted(dependencies):
                    hits.append((source.count("\n", 0, lexed[index][1]) + 1, dependency))
                if kind in {"struct", "union"} and d_end < end and tokens[d_end] in {"{", "("} and d_end in groups:
                    # Scan public fields inside struct/tuple definitions in the same module scope.
                    f_idx = d_end + 1
                    f_end = groups[d_end]
                    while f_idx < f_end:
                        f_pub, f_head = is_public_vis(f_idx)
                        if f_pub and f_head < f_end:
                            stop, f_deps = declaration(f_head)
                            for dependency in sorted(f_deps):
                                hits.append((source.count("\n", 0, lexed[f_idx][1]) + 1, dependency))
                            f_idx = stop + 1
                        else:
                            f_idx = groups.get(f_idx, f_idx) + 1
                    index = f_end + 1
                elif d_end < end and tokens[d_end] == "{" and d_end in groups:
                    index = groups[d_end] + 1
                else:
                    index = d_end + 1
                continue
            if kind in {"fn", "struct", "enum", "trait", "union", "impl"}:
                stop = rust_decl_end(tokens, groups, head, {";", "{"})
                if stop < end and tokens[stop] == "{" and stop in groups:
                    index = groups[stop] + 1
                else:
                    index = stop + 1
                continue
            if kind == "use":
                stop = rust_decl_end(tokens, groups, head + 1, {";", "}"})
                index = stop + 1
                continue
            if index in groups:
                # Recurse into macro invocations like `records! { ... }` preserving current module imports.
                if tokens[index] == "{" and index > 0 and tokens[index - 1] == "!":
                    scan_scope(index + 1, groups[index], aliases, globs)
                index = groups[index] + 1
            else:
                index += 1

    scan_scope(0, len(tokens), {}, set())
    for hit in hits:
        yield hit


def check_public_dependency_types(sources: dict[Path, str], errors: list[str]) -> None:
    for path, source in sorted(sources.items()):
        if path.suffix != ".rs" or not path.is_relative_to(ROOT / "crates"):
            continue
        if not any(name in source for name in PRIVATE_API_DEPENDENCIES):
            continue
        for line, dependency in public_dependency_uses(source):
            errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: keep {dependency} out of public API declarations")


def scan_runtime_file(
    path: Path, source: str, files: set[Path],
    extra_rule: Callable[[list[str], int], str | None] | None = None,
) -> tuple[list[tuple[int, str]], list[tuple[Path, bool]]]:
    violations: list[tuple[int, str]] = []
    # Record every external module edge, including test-only edges, so a file
    # reached through a production module is still checked even if tests reuse it.
    modules: list[tuple[Path, bool]] = []
    lexed = list(rust_tokens(source))
    tokens = [token for token, _ in lexed]
    groups = rust_groups(tokens)

    def attributes(index: int, marker: list[str]) -> tuple[int, bool, str | None]:
        test_only = False
        path_override = None
        while tokens[index:index + len(marker)] == marker:
            bracket = index + len(marker) - 1
            end = groups.get(bracket)
            if end is None:
                break
            attr = tokens[bracket + 1:end]
            test_only |= attr == ["test"] or (
                attr[:2] == ["cfg", "("] and production_cfg(attr[2:-1]) is False
            )
            if len(attr) == 3 and attr[:2] == ["path", "="]:
                path_override = rust_path_literal(attr[2])
            index = end + 1
        return index, test_only, path_override

    def skip_item(index: int, end: int) -> int:
        # A test-only import or initializer can contain a braced group before its semicolon.
        semicolon_item = tokens[index] in {"use", "static", "let"} or (
            tokens[index] == "const" and tokens[index + 1:index + 2] not in (["fn"], ["unsafe"])
        )
        while index < end and tokens[index] not in {";", ","}:
            if index in groups:
                if tokens[index] == "{" and not semicolon_item:
                    return groups[index] + 1
                index = groups[index]
            index += 1
        return index + 1

    def scan(start: int, end: int, module_dir: Path, path_dir: Path, test_only: bool = False) -> None:
        index, inner_test, _ = attributes(start, ["#", "!", "["])
        test_only |= inner_test
        while index < end:
            index, item_test, override = attributes(index, ["#", "["])
            if index >= end:
                break
            head = index
            if tokens[head] == "pub":
                head += 1
                if tokens[head:head + 1] == ["("]:
                    head = groups[head] + 1
            if head + 2 < end and tokens[head] == "mod":
                name, terminator = tokens[head + 1:head + 3]
                body = head + 2
                if terminator == ";":
                    candidates = ((path_dir / override.replace("\\", "/"),) if override is not None else (
                        module_dir / f"{name}.rs", module_dir / name / "mod.rs",
                    ))
                    for candidate in candidates:
                        candidate = candidate.resolve()
                        if candidate in files:
                            modules.append((candidate, test_only or item_test))
                    index = body + 1
                    continue
                if terminator == "{" and body in groups:
                    child_dir = (path_dir / override.replace("\\", "/")
                                 if override is not None else module_dir / name)
                    scan(body + 1, groups[body], child_dir, child_dir, test_only or item_test)
                    index = groups[body] + 1
                    continue
            if item_test:
                index = skip_item(head, end)
                continue
            if not test_only:
                token = tokens[index]
                suffix = tokens[index + 1:index + 3]
                if extra_rule is not None and (api := extra_rule(tokens, index)):
                    violations.append((lexed[index][1], api))
                if token in {"Instant", "SystemTime"} and suffix == ["::", "now"]:
                    violations.append((lexed[index][1], f"{token}::now"))
                if token in {"std", "tokio"} and suffix == ["::", "fs"]:
                    violations.append((lexed[index][1], f"{token}::fs"))
                if token in {"std", "tokio"} and suffix == ["::", "{"]:
                    member = index + 3
                    while member < groups.get(index + 2, member):
                        if tokens[member] == "fs":
                            violations.append((lexed[member][1], f"{token}::fs"))
                            break
                        member = groups.get(member, member) + 1
            index += 1

    module_dir = path.parent if path.name in {"lib.rs", "main.rs", "mod.rs"} else path.with_suffix("")
    scan(0, len(tokens), module_dir, path.parent)
    newlines = [match.start() for match in re.finditer("\n", source)] if violations else []
    return [(bisect_right(newlines, offset) + 1, api) for offset, api in violations], modules


def check_runtime_sources(sources: dict[Path, str], errors: list[str]) -> None:
    if not any(RUNTIME_API.search(source) for source in sources.values()):
        return
    for path, line, api in production_runtime_violations(sources):
        report_path = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else path
        errors.append(f"{report_path}:{line}: {api} is forbidden in hostless runtime source; inject time and assets")


def production_runtime_violations(
    sources: dict[Path, str], extra_rule: Callable[[list[str], int], str | None] | None = None,
) -> Iterator[tuple[Path, int, str]]:
    files = set(sources)
    scans = {path: scan_runtime_file(path, source, files, extra_rule) for path, source in sources.items()}
    referenced = {target for _, modules in scans.values() for target, _ in modules}
    pending = list(files - referenced)
    production = set(pending)
    while pending:
        _, modules = scans[pending.pop()]
        for target, test_only in modules:
            if not test_only and target not in production:
                production.add(target)
                pending.append(target)
    for path in sorted(production):
        for line, api in scans[path][0]:
            yield path, line, api


RAW_PRESENTATION_METHODS = {
    "open_layer", "open_layer_for_seat", "open_layer_with_command_context",
    "open_portal_overlay", "open_portal_overlay_for_seat", "open_presentation",
    "replace_presentation",
}


def raw_presentation_call(tokens: list[str], index: int) -> str | None:
    if tokens[index:index + 4] == ["Layer", "::", "new", "("]:
        return "Layer::new"
    token = tokens[index]
    if (token in RAW_PRESENTATION_METHODS and index > 0
            and tokens[index - 1] in {".", "::"} and tokens[index + 1:index + 2] == ["("]):
        return token
    return None


def check_base_floating(sources: dict[Path, str], errors: list[str]) -> None:
    controls = ROOT / "crates" / "fret-base" / "src" / "controls"
    for path, line, api in production_runtime_violations(sources, raw_presentation_call):
        if path.is_relative_to(controls) and api in RAW_PRESENTATION_METHODS | {"Layer::new"}:
            errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: {api}; use BaseRuntime's floating subsystem")


def read_manifest(path: Path) -> dict:
    with path.open("rb") as file:
        return tomllib.load(file)


OFFICIAL_LIBRARY_EXTERN_ALLOWLIST = frozenset({
    "registries/fret-ui-app/src/gallery.fret",
    "kits/fret-ui-assets/assets/fret-ui-app/src/gallery.fret",
    "registries/fret-ui-studio/src/gallery.fret",
    "kits/fret-ui-assets/assets/fret-ui-studio/src/gallery.fret",
})

LIBRARY_EXTERN_DECL_RE = re.compile(
    r"^\s*(?:export(?:\s*\(\s*package\s*\))?\s+)?extern\b",
)


def strip_fret_comments_and_strings(source: str) -> str:
    """Replace comments and string contents with spaces while preserving line numbers."""
    out: list[str] = []
    i = 0
    n = len(source)
    block_depth = 0
    in_string = False
    while i < n:
        ch = source[i]
        nxt = source[i + 1] if i + 1 < n else ""
        if block_depth > 0:
            if ch == "/" and nxt == "*":
                block_depth += 1
                out.append("  ")
                i += 2
            elif ch == "*" and nxt == "/":
                block_depth -= 1
                out.append("  ")
                i += 2
            elif ch == "\n":
                out.append("\n")
                i += 1
            else:
                out.append(" ")
                i += 1
        elif in_string:
            if ch == "\\" and i + 1 < n:
                out.append("\n" if nxt == "\n" else "  ")
                i += 2
            elif ch == '"':
                in_string = False
                out.append('"')
                i += 1
            elif ch == "\n":
                out.append("\n")
                i += 1
            else:
                out.append(" ")
                i += 1
        elif ch == "/" and nxt == "/":
            out.append("  ")
            i += 2
            while i < n and source[i] != "\n":
                out.append(" ")
                i += 1
        elif ch == "/" and nxt == "*":
            block_depth = 1
            out.append("  ")
            i += 2
        elif ch == '"':
            in_string = True
            out.append('"')
            i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def check_official_library_externs(
    errors: list[str],
    sources: dict[Path, str] | None = None,
) -> None:
    """Forbid global `extern` host-key bindings in reusable official library modules.

    Library components must accept data through props rather than binding global
    host keys directly; otherwise downstream app modules hit E207 host-key
    collisions without being able to import the library's `extern` (E109).
    """
    if sources is None:
        sources = {}
        for source_manifest, mirror_manifest, _ in OFFICIAL_LIBRARY_FACADES:
            for manifest_rel in (source_manifest, mirror_manifest):
                src_dir = (ROOT / manifest_rel).parent / "src"
                if src_dir.is_dir():
                    for path in sorted(src_dir.rglob("*.fret")):
                        sources[path] = path.read_text(encoding="utf-8")
    for path, content in sorted(sources.items()):
        rel = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else path.as_posix()
        if rel in OFFICIAL_LIBRARY_EXTERN_ALLOWLIST:
            continue
        cleaned = strip_fret_comments_and_strings(content)
        for lineno, line in enumerate(cleaned.splitlines(), start=1):
            if LIBRARY_EXTERN_DECL_RE.match(line):
                errors.append(
                    f"{rel}:{lineno}: reusable library module declares global `extern` host binding "
                    "(cross-package E207 collision hazard); pass data through component props instead"
                )


def check_official_library_facades(errors: list[str]) -> None:
    for source_manifest, mirror_manifest, expected in OFFICIAL_LIBRARY_FACADES:
        for relative in (source_manifest, mirror_manifest):
            try:
                exports = read_manifest(ROOT / relative).get("exports")
            except (OSError, ValueError) as error:
                errors.append(f"{relative}: could not read library manifest: {error}")
                continue
            if not isinstance(exports, dict):
                errors.append(f"{relative}: missing [exports] table for official library facades")
                continue
            for subpath in sorted(exports.keys() - expected.keys()):
                errors.append(f"{relative}: [exports] entry {subpath!r} is outside the official library facades")
            for subpath, module in expected.items():
                if exports.get(subpath) != module:
                    errors.append(f"{relative}: [exports] entry {subpath!r} must resolve to {module!r}")


def in_families(name: str, families: set[str]) -> bool:
    name = name.replace("_", "-")
    return any(name == family or name.startswith(f"{family}-") for family in families)


def declared_package_names(dependencies: dict) -> set[str]:
    return {
        spec.get("package", alias) if isinstance(spec, dict) else alias
        for alias, spec in dependencies.items()
    }


def check_dependency_policy(
    path: Path,
    dependencies: set[str],
    errors: list[str],
    *,
    workspace_member: bool = True,
    package_name: str | None = None,
) -> None:
    if path.is_relative_to(ROOT):
        path = path.relative_to(ROOT)
    if workspace_member and "chrono" in dependencies:
        errors.append(f"{path.as_posix()}: chrono is forbidden in Fret workspace dependencies")
    if "fret-dock" in dependencies:
        errors.append(f"{path.as_posix()}: fret-dock is a retired package")
    for dep in ("dockspace", "dockspace_chrome"):
        if dep == "dockspace" and not workspace_member and package_name == "dockspace_chrome":
            continue
        if dep in dependencies and path not in DOCKSPACE_OWNERS:
            errors.append(f"{path.as_posix()}: {dep} may only be declared by fret-host and fret-dockspace")


def check_patches(path: Path, manifest: dict, errors: list[str]) -> None:
    patches = declared_package_names(manifest.get("patch", {}).get("crates-io", {}))
    for name in sorted(patches & BANNED_PACKAGES):
        errors.append(f"{path.as_posix()}: {name} is forbidden in [patch.crates-io]")


def check_workspace(cargo: CargoQueries, manifest: str, allowed: dict[str, set[str]], errors: list[str]) -> None:
    root_path = ROOT / manifest
    root = read_manifest(root_path)
    workspace = root["workspace"]
    workspace_lints = workspace.get("lints", {})
    check_dependency_policy(Path(manifest), declared_package_names(workspace.get("dependencies", {})), errors)
    check_patches(Path(manifest), root, errors)

    lockfile = Path(manifest).with_name("Cargo.lock")
    lock = read_manifest(ROOT / lockfile)
    locked_names = {pkg["name"] for pkg in lock.get("package", []) + lock.get("patch", {}).get("unused", [])}
    for name in sorted(locked_names & BANNED_PACKAGES):
        errors.append(f"{lockfile.as_posix()}: {name} is forbidden in the workspace lockfile")

    # Metadata declarations include inactive dependencies and use the actual package name.
    # All features expose additional optional packages whose own declarations must be checked.
    meta = json.loads(cargo.output(
        "metadata", "--locked", "--all-features", "--format-version", "1", "--manifest-path", manifest,
    ))
    members = set(meta["workspace_members"])
    packages = {pkg["name"]: pkg for pkg in meta["packages"] if pkg["id"] in members}
    for pkg in meta["packages"]:
        if pkg["id"] not in members:
            # Product lockfiles catch chrono when they enter resolution.
            check_dependency_policy(
                Path(pkg["manifest_path"]),
                {dep["name"] for dep in pkg["dependencies"]},
                errors,
                workspace_member=False,
                package_name=pkg["name"],
            )

    unknown = sorted(set(packages) - set(allowed))
    if unknown:
        errors.append(
            f"{manifest}: unregistered workspace crate(s) {unknown}. "
            "Register their dependency boundaries in tools/check_boundaries.py."
        )

    missing = sorted(set(allowed) - set(packages))
    if missing:
        errors.append(f"{manifest}: registered crate(s) missing from workspace {missing}")

    for name, pkg in sorted(packages.items()):
        error_count = len(errors)
        path = Path(pkg["manifest_path"])
        check_dependency_policy(path, {dep["name"] for dep in pkg["dependencies"]}, errors)
        dependencies = {
            dep["name"]
            for dep in pkg["dependencies"]
            if dep.get("kind") != "dev" or name in {"fret-driver", "fret-syntax", "fret-loader"}
        }
        internal_deps = {dep for dep in dependencies if dep.startswith("fret-")}
        disallowed_internal = sorted(internal_deps - allowed.get(name, set()))
        if disallowed_internal:
            errors.append(
                f"{name}: disallowed internal dependencies {disallowed_internal}"
            )

        external = dependencies - internal_deps
        disallowed_external = external & FORBIDDEN_EXTERNAL_DEPS.get(name, set())
        if name in HOSTLESS:
            disallowed_external |= external & (HOST_DEPS | PROC_MACRO_DEPS)
            disallowed_external |= {dep for dep in external if in_families(dep, {"winit"})}
        if name in ALLOWED_EXTERNAL_DEPS:
            disallowed_external |= external - ALLOWED_EXTERNAL_DEPS[name]
        disallowed_external |= {
            dep for dep in external
            if in_families(dep, ENGINE_FAMILIES)
        }
        if disallowed_external:
            errors.append(
                f"{name}: forbidden external dependencies {sorted(disallowed_external)}"
            )
        headless_dep = FEATURE_FREE_HEADLESS_DEPS.get(name)
        if headless_dep is not None and any(
            dep["name"] == headless_dep and (dep.get("uses_default_features", True) or dep.get("features"))
            for dep in pkg["dependencies"] if dep.get("kind") != "dev"
        ):
            errors.append(f"{name}: {headless_dep} must use its feature-free headless build")
        if name == "fret-driver":
            chain = resolved_dependency_chain(
                meta, name, set(), DRIVER_FORBIDDEN_FAMILIES, include_root_dev=True,
            )
            if chain:
                errors.append(f"{name}: forbidden platform dependency chain: {chain}")

        package_manifest = root if path == root_path else read_manifest(path)
        if path != root_path:
            check_patches(path.relative_to(ROOT), package_manifest, errors)
        lints = package_manifest.get("lints", {})
        if lints.get("workspace"):
            lints = workspace_lints
        if lints.get("rust", {}).get("unsafe_code") != "forbid":
            errors.append(f'{name}: expected unsafe_code = "forbid"')
        if name in ALLOWED_INTERNAL_DEPS and any(
            "proc-macro" in target["kind"] for target in pkg["targets"]
        ):
            errors.append(f"{name}: runtime crates cannot expose proc-macros")

        if name in RUNTIME_SOURCE_CRATES:
            check_runtime_sources({
                source: source.read_text(encoding="utf-8")
                for source in (path.parent / "src").rglob("*.rs")
            }, errors)

        status = "OK" if len(errors) == error_count else "FAILED"
        print(f"  {name:16s}  [{status}]")

    check_dependency_closures(cargo, manifest, set(packages), errors)


def first_dependency_chain(
    cargo: CargoQueries, manifest: str, root: str, target: str, forbidden: set[str], families: set[str],
    *, edges: str = "normal,build",
) -> str | None:
    output = cargo.output(
        "tree", "--locked", "--manifest-path", manifest, "--package", root,
        "--edges", edges, "--target", target, "--prefix", "depth", "--format", " {p}",
    )
    chain: list[str] = []
    for line in output.splitlines():
        depth, name, _ = line.split(maxsplit=2)
        del chain[int(depth):]
        chain.append(name)
        if name in forbidden or in_families(name, families):
            return " -> ".join(chain)
    return None


def check_dependency_closures(cargo: CargoQueries, manifest: str, packages: set[str], errors: list[str]) -> None:
    for label, roots, forbidden, families in (
        ("minimal embedding", MINIMAL_ROOTS, MINIMAL_FORBIDDEN, MINIMAL_FORBIDDEN_FAMILIES),
        ("datetime civil-only", {"fret-datetime"}, {"jiff-tzdb", "jiff-static", "jiff-tzdb-platform"}, set()),
        ("game default features", {"fret-game"}, {"fret-canvas"}, set()),
        ("LSP", {"fret-lsp"}, LSP_FORBIDDEN, LSP_FORBIDDEN_FAMILIES),
        ("headless tooling", {"fret-tooling"}, LSP_FORBIDDEN | {"png"}, LSP_FORBIDDEN_FAMILIES),
    ):
        for root in sorted(roots & packages):
            if violation := confirmed_dependency_chain(cargo, manifest, root, forbidden, families):
                target, chain = violation
                errors.append(f"{manifest}: forbidden {label} dependency chain for {target}: {chain}")


def confirmed_dependency_chain(
    cargo: CargoQueries, manifest: str, root: str, forbidden: set[str], families: set[str],
    *, edges: str = "normal,build",
) -> tuple[str, str] | None:
    # The all-target tree may combine edges from incompatible platforms. Confirm
    # on a concrete target, keeping Cargo's distinction between host and target.
    if first_dependency_chain(cargo, manifest, root, "all", forbidden, families, edges=edges) is None:
        return None
    targets = subprocess.check_output(["rustc", "--print", "target-list"], cwd=ROOT, text=True)
    for target in dict.fromkeys((*CI_TARGETS, *targets.split())):
        if chain := first_dependency_chain(cargo, manifest, root, target, forbidden, families, edges=edges):
            return target, chain
    return None


def check_compiler_leakage(cargo: CargoQueries, errors: list[str]) -> None:
    for manifest, roots in COMPILER_FREE_ROOTS.items():
        for root in sorted(roots):
            try:
                violation = confirmed_dependency_chain(
                    cargo, manifest, root, COMPILER_DEPS, set(), edges="normal",
                )
            except (OSError, ValueError, subprocess.CalledProcessError) as error:
                errors.append(f"{manifest}: could not check {root} for compiler leakage: {error}")
                continue
            if violation:
                target, chain = violation
                errors.append(f"{manifest}: compiler leakage in default normal dependencies for {target}: {chain}")


def resolved_dependency_chain(
    meta: dict, root: str, forbidden: set[str], families: set[str], *, include_root_dev: bool = False,
) -> str | None:
    packages = {pkg["id"]: pkg["name"] for pkg in meta["packages"]}
    nodes = {node["id"]: node for node in meta["resolve"]["nodes"]}
    member, = (pkg for pkg in meta["workspace_members"] if packages[pkg] == root)
    pending = [(member, [root])]
    seen = set()
    while pending:
        package, chain = pending.pop()
        if package in seen:
            continue
        seen.add(package)
        if packages[package] in forbidden or in_families(packages[package], families):
            return " -> ".join(chain)
        for dep in sorted(nodes[package]["deps"], key=lambda dep: dep["pkg"], reverse=True):
            root_dev = include_root_dev and package == member
            if root_dev or any(kind["kind"] != "dev" for kind in dep["dep_kinds"]):
                pending.append((dep["pkg"], chain + [packages[dep["pkg"]]]))
    return None


def check_host_sources(sources: dict[Path, str], errors: list[str]) -> None:
    host = ROOT / "crates" / "fret-host"
    for path, source in sorted(sources.items()):
        relative = path.relative_to(host)
        layer = relative.parts[1] if relative.parts[0] == "src" else ""
        inner_layer = layer in {"driver_core", "surface"}
        tokens = list(rust_tokens(source))
        for index, (token, offset) in enumerate(tokens):
            previous = tokens[index - 1][0] if index else ""
            following = [member for member, _ in tokens[index + 1:index + 3]]
            violation = None
            if inner_layer and in_families(token, {"winit"}):
                violation = "native window types belong in the shell"
            elif inner_layer and token in {"shell", "session", "app_host"} and (
                previous in {"::", "{", ","} or following[:1] == ["::"]
            ):
                violation = "inner layers must not import the shell"
            elif token == "__private" and previous in {"::", "{", ","}:
                violation = "use the public hostless crate ABI"
            elif token == "include" and following[:1] == ["!"]:
                violation = "use public crates instead of including Rust source"
            elif token == "path" and previous == "[" and len(following) == 2 and following[0] == "=":
                candidate = following[1].strip('"')
                root = host / "src" / layer if inner_layer else host
                if not (path.parent / candidate).resolve().is_relative_to(root):
                    violation = "Rust module source must stay inside its host layer"
            if violation:
                line = source.count("\n", 0, offset) + 1
                errors.append(f"fret-host/{relative.as_posix()}:{line}: {token}: {violation}")


def check_cpu_resolution(
    cargo: CargoQueries, label: str, manifest: str, root: str, lock_flags: list[str], errors: list[str],
) -> None:
    for target in CI_TARGETS:
        try:
            meta = json.loads(cargo.output(
                "metadata", *lock_flags, "--format-version", "1",
                "--no-default-features", "--features", "backend-cpu",
                "--filter-platform", target, "--manifest-path", manifest,
            ))
            chain = resolved_dependency_chain(meta, root, {"fret-wgpu"}, {"wgpu", "naga"})
            if chain:
                errors.append(f"{label}: forbidden CPU-only dependency for {target}: {chain}")
        except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
            errors.append(f"{label}: could not check CPU-only dependency closure for {target}: {error}")


def check_cpu_host(cargo: CargoQueries, errors: list[str]) -> None:
    driver = "crates/fret-driver/Cargo.toml"
    check_cpu_resolution(cargo, driver, driver, "fret-driver", ["--locked"], errors)
    host = "crates/fret-host/Cargo.toml"
    check_cpu_resolution(cargo, host, host, "fret-host", ["--locked"], errors)

    starter = "examples/settings-starter/Cargo.toml"
    source = ROOT / starter
    # A standalone example has its own lockfile. Resolve local manifest edits
    # against a copy so the dependency gate can run on a read-only checkout.
    try:
        with tempfile.TemporaryDirectory(prefix="fret-cpu-boundary-") as temporary:
            scratch = Path(temporary)
            manifest = scratch / "Cargo.toml"
            manifest.write_text(re.sub(
                r'\bpath\s*=\s*"(\.\./[^"]+)"',
                lambda match: "path = " + json.dumps(str((source.parent / match[1]).resolve())),
                source.read_text(encoding="utf-8"),
            ), encoding="utf-8")
            shutil.copyfile(source.with_name("Cargo.lock"), scratch / "Cargo.lock")
            shutil.copytree(source.parent / "src", scratch / "src")
            check_cpu_resolution(cargo, starter, str(manifest), "fret-settings-starter", [], errors)
    except OSError as error:
        errors.append(f"{starter}: could not prepare CPU-only dependency check: {error}")


def self_test() -> int:
    cases = (
        ("monotonic clock", "fn tick() { let _ = Instant::now(); }", ("Instant::now",)),
        ("wall clock", "fn tick() { let _ = std::time::SystemTime :: now(); }", ("SystemTime::now",)),
        ("filesystem", 'fn load() { let _ = std::fs::read("asset"); }', ("std::fs",)),
        ("Tokio filesystem", 'async fn load() { let _ = tokio :: fs::read("asset").await; }', ("tokio::fs",)),
        ("grouped import", "use std::{io, fs as files, time::Duration};", ("std::fs",)),
        ("test module", '#[cfg(test)] mod tests { fn read() { std::fs::read("asset"); Instant::now(); } }', ()),
        ("test-only import", "#[cfg(test)] use std::{fs, time::Instant};", ()),
        ("platform test module", '#[cfg(all(test, feature = "fixture"))] mod tests { fn tick() { SystemTime::now(); } }', ()),
        ("platform production module", '#[cfg(any(test, feature = "runtime"))] mod both { fn tick() { SystemTime::now(); } }', ("SystemTime::now",)),
        ("production after test", '#[cfg(test)] mod tests { fn fake() { let x = "}"; } }\nfn tick() { Instant::now(); }', ("Instant::now",)),
        ("line and nested block comments", "// Instant::now()\n/* outer /* std::fs */ SystemTime::now() */", ()),
        ("escaped literal", r'const SRC: &str = "\" Instant::now(); std::fs::read(\"x\");";', ()),
        ("raw and byte literals", 'const SRC: &str = r##" #[cfg(test)] " tokio::fs "##; const BYTES: &[u8] = br#"SystemTime::now()"#;', ()),
        ("character and lifetime", "fn tick<'a>(_: &'a str) { let _ = ('}', '\\''); Instant::now(); }", ("Instant::now",)),
        ("injected time", "use std::time::{Duration, Instant}; fn tick(now: Instant) {}", ()),
    )
    root = ROOT / "src" / "lib.rs"
    failed = False
    for label, source, expected in cases:
        errors: list[str] = []
        check_runtime_sources({root: source}, errors)
        if len(errors) != len(expected) or any(api not in error for api, error in zip(expected, errors)):
            print(f"{label}: expected {expected}, got {errors}", file=sys.stderr)
            failed = True

    child = root.with_name("fixture.rs")
    nested = child.with_suffix("") / "nested.rs"
    for declaration, expected in (("#[cfg(test)] mod fixture;", 0), ("mod fixture;", 1)):
        errors = []
        check_runtime_sources({
            root: declaration, child: "mod nested;", nested: 'fn load() { std::fs::read("asset"); }',
        }, errors)
        if len(errors) != expected:
            print(f"out-of-line module {declaration}: expected {expected} findings, got {errors}", file=sys.stderr)
            failed = True
    hygiene_errors: list[str] = []
    check_base_seat_hygiene(
        {
            ROOT / "crates" / "fret-base" / "src" / "sample.rs": (
                "fn prod(tree: &UiTree) { let _ = tree.can_interact_in(s, n, i); "
                "let _ = tree.input_seat_generation(seat); let _ = tree.hit_test(root, point); "
                "let _ = tree.hit_test_with(root, point, filter); let _ = tree.tab_focus_from(root, n, false); "
                "let _ = tree.input_modifiers(); let _ = context.hit_at(tree, point); }\n"
                "#[cfg(test)] mod tests { fn ok(tree: &UiTree) { let _ = tree.can_interact_in(s, n, i); } }\n"
            ),
        },
        hygiene_errors,
    )
    if len(hygiene_errors) != 6:
        print(f"base seat hygiene self-test expected 6 findings, got {hygiene_errors}", file=sys.stderr)
        failed = True
    taffy_errors: list[str] = []
    check_taffy_encapsulation(
        {"workspace": {"dependencies": {"taffy": {"version": ">=0.16, =0.16.1", "default-features": True, "features": ["taffy_tree"]}}}},
        {
            ROOT / "crates" / "fret-core" / "src" / "layout.rs": (
                "// pub use taffy::style::Direction;\n"
                "pub use taffy::{Direction, Layout};\n"
            ),
            ROOT / "crates" / "fret-data" / "src" / "bad.rs": (
                "#[cfg(test)]\nmod tests { fn ok() {} }\n"
                "fn taffy() {}\n"
                "fn f() { let _ = taffy::style::Direction::Ltr; }\n"
            ),
        },
        taffy_errors,
    )
    if len(taffy_errors) != 5:
        print(f"taffy encapsulation self-test expected 5 findings, got {taffy_errors}", file=sys.stderr)
        failed = True
    if failed:
        return 1
    print(f"Hostless runtime source self-test passed ({len(cases) + 4} cases).")
    return 0


_HIT_CONTEXT = "Use the event's InputContext for secondary hit tests so the seat and hit filter stay intact"
_TAB_CONTEXT = "Use tab_focus_for_seat or tab_focus_from_for_seat for controller navigation"
BASE_SEAT_APIS = {
    "can_interact_in": "Use can_interact_for_seat(surface, seat, ...) for controller eligibility",
    "input_seat_generation": "Use SeatStamp via tree.seat_stamp(seat) and tree.is_seat_stamp_live(stamp)",
    "hit_test": _HIT_CONTEXT,
    "hit_test_with": _HIT_CONTEXT,
    "inspect_hit_test": _HIT_CONTEXT,
    "tab_focus": _TAB_CONTEXT,
    "tab_focus_from": _TAB_CONTEXT,
    "input_modifiers": "Use the event, press snapshot, or input_modifiers_for_seat for controller modifiers",
}


def base_seat_api(tokens: list[str], index: int) -> str | None:
    if index > 0 and tokens[index - 1] in {".", "::"} and tokens[index] in BASE_SEAT_APIS:
        return tokens[index]
    return None


def check_base_seat_hygiene(sources: dict[Path, str], errors: list[str]) -> None:
    """Ratchet: fret-base production code must use explicit seat and input context APIs."""
    for path, line, api in production_runtime_violations(sources, base_seat_api):
        if api in BASE_SEAT_APIS:
            report_path = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else str(path)
            errors.append(f"{report_path}:{line}: {BASE_SEAT_APIS[api]}")



def implicit_primary_call(tokens: list[str], index: int) -> str | None:
    api = base_seat_api(tokens, index)
    if api in {"can_interact_in", "input_modifiers"}:
        if tokens[index - 1] == "::":
            return api
        if api == "can_interact_in" and tokens[index + 1:index + 2] == ["("]:
            return api
        if api == "input_modifiers" and tokens[index + 1:index + 3] == ["(", ")"]:
            return api
    return None


def check_implicit_primary(sources: dict[Path, str], errors: list[str]) -> None:
    for path, line, api in production_runtime_violations(sources, implicit_primary_call):
        if api in {"can_interact_in", "input_modifiers"}:
            errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: {BASE_SEAT_APIS[api]}")


def rust_path_literal(token: str) -> str | None:
    if raw := re.fullmatch(r'r(?P<hashes>\#*)"(?P<body>.*)"(?P=hashes)', token, re.DOTALL):
        return raw["body"]
    if token.startswith('"'):
        # Decode Rust's non-JSON escapes used in ordinary string literals.
        token = re.sub(
            r'\\(?:x([0-7][0-9a-fA-F])|u\{([0-9a-fA-F_]+)\}|([0])|\r?\n[ \t\r\n]*)|\\.',
            lambda match: (
                json.dumps(chr(int((match[1] or match[2]).replace("_", ""), 16)))[1:-1]
                if match[1] or match[2]
                else r"\u0000" if match[3] else "" if "\n" in match[0] else match[0]
            ),
            token,
        )
        try:
            return json.loads(token)
        except (ValueError, TypeError):
            return None
    return None


def package_include_path(args: list[str], crate: Path) -> str | None:
    if len(args) == 1:
        return rust_path_literal(args[0])
    if args[:3] == ["concat", "!", "("] and args[-1:] == [")"]:
        pieces = args[3:-1]
        if pieces[:4] == ["env", "!", "(", '"CARGO_MANIFEST_DIR"'] and pieces[4:6] == [")", ","]:
            parts = [crate.as_posix()]
            pieces = pieces[6:]
        else:
            parts = []
        for piece in pieces[::2]:
            literal = rust_path_literal(piece)
            if literal is None:
                return None
            parts.append(literal)
        if any(separator != "," for separator in pieces[1::2]):
            return None
        return "".join(parts)
    return None


def path_attributes(tokens: list[str], groups: dict[int, int], start: int, end: int):
    """Read outer `path` attributes, including any alternatives inside `cfg_attr`."""
    if tokens[start:start + 2] == ["path", "="]:
        yield False, rust_path_literal(tokens[start + 2]) if end == start + 3 else None
    elif tokens[start:start + 2] == ["cfg_attr", "("] and groups.get(start + 1) == end - 1:
        # The first argument is a predicate, where `path = "..."` is an ordinary cfg key.
        argument = start + 2
        index = argument
        while index < end:
            if tokens[index] in {",", ")"}:
                if argument != start + 2:
                    for _, literal in path_attributes(tokens, groups, argument, index):
                        yield True, literal
                argument = index + 1
            index = groups.get(index, index) + 1


def package_path_inputs(
    path: Path, source: str, crate: Path, *, attributes_only: bool = False, target_root: bool = False,
) -> Iterator[tuple[int, Path, str | None]]:
    lexed = list(rust_tokens(source))
    tokens = [token for token, _ in lexed]
    groups = rust_groups(tokens)
    out_dir = ["concat", "!", "(", "env", "!", "(", '"OUT_DIR"', ")", ","]
    newlines = [match.start() for match in re.finditer("\n", source)]

    def scan(start: int, end: int, module_dirs: set[Path], attribute_dirs: set[Path]):
        index = start
        overrides = []
        while index < end:
            token = tokens[index]
            line = bisect_right(newlines, lexed[index][1]) + 1
            if token == "#" and tokens[index + 1:index + 2] == ["["]:
                attr_end = groups.get(index + 1, index + 2)
                attr = tokens[index + 2:attr_end]
                for conditional, literal in path_attributes(tokens, groups, index + 2, attr_end):
                    for directory in sorted(attribute_dirs):
                        yield line, directory, literal
                    overrides.append((conditional, literal))
                # Other attributes can contain include macros, such as #[doc = include_str!(...)].
                if not attributes_only and attr[:1] not in (["path"], ["cfg_attr"], ["cfg"]):
                    yield from scan(index + 2, attr_end, module_dirs, attribute_dirs)
                index = attr_end + 1
                continue
            if token == "pub":
                index += 1
                if tokens[index:index + 1] == ["("]:
                    index = groups.get(index, index) + 1
                continue
            if (not attributes_only and token in {"include", "include_str", "include_bytes"}
                    and tokens[index + 1:index + 2] == ["!"]):
                stop = groups.get(index + 2)
                if stop is not None:
                    args = tokens[index + 3:stop]
                    if args[-1:] == [","]:
                        args.pop()
                    generated = False
                    if args[:len(out_dir)] == out_dir:
                        suffix = package_include_path(["concat", "!", "(", *args[len(out_dir):]], crate)
                        if suffix and suffix.startswith(("/", "\\")):
                            parts = suffix.replace("\\", "/").removeprefix("/").split("/")
                            generated = all(part not in {"", ".."} and ":" not in part for part in parts)
                    if not generated:
                        yield line, path.parent, package_include_path(args, crate)
            if token == "mod" and tokens[index + 2:index + 3] == ["{"]:
                body = index + 2
                if body in groups:
                    if not attributes_only and any(conditional for conditional, _ in overrides):
                        for directory in sorted(attribute_dirs):
                            yield line, directory, None
                    children = {
                        directory / literal.replace("\\", "/")
                        for directory in attribute_dirs
                        for _, literal in overrides if literal is not None
                    }
                    if all(conditional for conditional, _ in overrides):
                        children.update(directory / tokens[index + 1] for directory in module_dirs)
                    yield from scan(body + 1, groups[body], children, children)
                    index = groups[body]
            overrides.clear()
            index += 1

    module_dir = path.parent if target_root or path.name in {"lib.rs", "main.rs", "mod.rs"} else path.with_suffix("")
    yield from scan(0, len(tokens), {module_dir}, {path.parent})


def cargo_source_targets(root: Path, manifest: dict) -> set[Path]:
    """Identify crate entry files, whose inline module paths start beside the file."""
    package = manifest["package"]
    targets = set()
    build = package.get("build", "build.rs")
    if isinstance(build, str):
        targets.add(root / build)
    lib_path = manifest.get("lib", {}).get("path", "src/lib.rs")
    targets.add(root / lib_path)
    for kind, directory in (("bin", "src/bin"), ("test", "tests"), ("example", "examples"), ("bench", "benches")):
        targets.update(root / target["path"] for target in manifest.get(kind, ()) if "path" in target)
        if package.get(f"auto{kind}s", True):
            targets.update((root / directory).glob("*.rs"))
    return targets


def check_module_path_boundaries(errors: list[str]) -> None:
    files = sorted(walk_source_roots(MODULE_PATH_ROOTS))
    packages = {}
    for path in files:
        if path.name == "Cargo.toml" and "package" in (manifest := read_manifest(path)):
            packages[path.parent] = cargo_source_targets(path.parent, manifest)

    def owner(path: Path) -> Path | None:
        return next((parent for parent in (path, *path.parents) if parent in packages), None)

    pending = [(path, path in packages.get(owner(path), ()))
               for path in files if path.suffix == ".rs"]
    visited = set()
    for source, target_root in pending:
        key = (source.resolve(), target_root)
        if key in visited:
            continue
        visited.add(key)
        if "path" not in (text := source.read_text(encoding="utf-8")):
            continue
        crate = owner(source)
        for line, base, literal in package_path_inputs(
            source, text, crate or ROOT, attributes_only=True, target_root=target_root,
        ):
            location = f"{source.relative_to(ROOT).as_posix()}:{line}"
            if literal is None:
                errors.append(f"{location}: cannot resolve #[path] statically")
                continue
            if crate is None:
                errors.append(f"{location}: #[path] has no owning Cargo package")
                continue
            relative = Path(literal.replace("\\", "/"))
            try:
                target = (base / relative).resolve()
            except (OSError, RuntimeError, ValueError):
                errors.append(f"{location}: invalid #[path] {literal!r}")
                continue
            foreign_drive = PureWindowsPath(literal).drive and not relative.is_absolute()
            if foreign_drive or not target.is_relative_to(crate):
                errors.append(f"{location}: #[path] {literal!r} escapes the Cargo package root")
            elif owner(target) != crate:
                errors.append(f"{location}: #[path] {literal!r} enters another Cargo package")
            elif target.is_file():
                # Like a crate root, an explicit module starts inline paths beside the
                # file, independent of its suffix. The same file may also be a plain mod.
                pending.append((target, True))


def _matches_path_segments(pattern: list[str], parts: tuple[str, ...]) -> bool:
    """Match anchored gitignore segments. An interior ** can also match zero directories."""
    reachable = {0}
    for index, segment in enumerate(pattern):
        if segment == "**":
            first = min(reachable, default=len(parts) + 1)
            # A trailing /** matches descendants, excluding the directory itself.
            reachable = set(range(first + (index == len(pattern) - 1), len(parts) + 1))
        else:
            reachable = {
                offset + 1 for offset in reachable
                if offset < len(parts) and fnmatch.fnmatchcase(parts[offset], segment)
            }
        if not reachable:
            return False
    return len(parts) in reachable


def package_path_matches(relative: Path, patterns: list[str], *, directory: bool = False) -> bool:
    matched = False
    for pattern in patterns:
        negate = pattern.startswith("!")
        pattern = pattern.removeprefix("!")
        directories_only = pattern.endswith("/")
        pattern = pattern.removesuffix("/")
        anchored = "/" in pattern
        pattern = pattern.removeprefix("/")
        if not pattern:
            continue
        parts = relative.parts
        end = len(parts) + (directory or not directories_only)
        if anchored:
            segments = pattern.split("/")
            applies = any(_matches_path_segments(segments, parts[:size]) for size in range(1, end))
        else:
            applies = any(fnmatch.fnmatchcase(part, pattern) for part in parts[:end - 1])
        if applies:
            matched = not negate
    return matched


def check_src_packaging(errors: list[str]) -> None:
    for family in ("crates", "kits", "ffi", "bridges"):
        for manifest in sorted((ROOT / family).glob("*/Cargo.toml")):
            package = read_manifest(manifest).get("package", {})
            if not package or package.get("publish", True) in (False, []):
                continue
            crate = manifest.parent.resolve()
            exclusions = package.get("exclude", [])
            includes = package.get("include", [])
            for source in sorted((crate / "src").rglob("*.rs")):
                for line, base, relative in package_path_inputs(source, source.read_text(encoding="utf-8"), crate):
                    location = f"{source.relative_to(ROOT).as_posix()}:{line}"
                    if relative is None:
                        errors.append(f"{location}: cannot resolve packaging input statically")
                        continue
                    candidate = base / relative.replace("\\", "/")
                    try:
                        target = candidate.resolve()
                    except (OSError, RuntimeError, ValueError):
                        errors.append(f"{location}: invalid packaging input {relative!r}")
                        continue
                    if not target.is_relative_to(crate):
                        errors.append(f"{location}: packaging input {relative!r} escapes the crate root")
                    else:
                        name = target.relative_to(crate)
                        if includes:
                            omitted = name not in {Path("Cargo.toml"), Path("Cargo.lock")} and not package_path_matches(
                                name, includes, directory=target.is_dir(),
                            )
                        else:
                            omitted = package_path_matches(name, exclusions, directory=target.is_dir())
                        if omitted:
                            errors.append(f"{location}: packaging input {relative!r} enters an excluded path")

def _taffy_version_has_exact_pin(version: str) -> bool:
    return any(part.strip().startswith("=") for part in version.split(","))


def _iter_taffy_dep_specs(manifest: dict):
    """Yield every dependency spec targeting `taffy` across normal, dev, build, and target tables."""
    dep_sections = [
        ("dependencies", manifest.get("dependencies")),
        ("dev-dependencies", manifest.get("dev-dependencies")),
        ("build-dependencies", manifest.get("build-dependencies")),
    ]
    targets = manifest.get("target")
    if isinstance(targets, dict):
        for cfg_key, table in targets.items():
            if isinstance(table, dict):
                for section_name in ("dependencies", "dev-dependencies", "build-dependencies"):
                    dep_sections.append((f"target.{cfg_key}.{section_name}", table.get(section_name)))
    for section_label, section in dep_sections:
        if not isinstance(section, dict):
            continue
        for dep_key, spec in section.items():
            pkg = spec.get("package", dep_key) if isinstance(spec, dict) else dep_key
            if pkg == "taffy":
                yield section_label, dep_key, spec


def _scan_taffy_production_violations(source: str, is_fret_core: bool) -> list[tuple[int, str]]:
    """Token-aware, cfg(test)-aware scan for taffy leakage without comment/string false positives."""
    if "taffy" not in source:
        return []
    lexed = list(rust_tokens(source))
    tokens = [token for token, _ in lexed]
    groups = rust_groups(tokens)
    violations: list[tuple[int, str]] = []

    def attributes(index: int, marker: list[str]) -> tuple[int, bool]:
        test_only = False
        while tokens[index:index + len(marker)] == marker:
            bracket = index + len(marker) - 1
            end = groups.get(bracket)
            if end is None:
                break
            attr = tokens[bracket + 1:end]
            test_only |= attr == ["test"] or (
                attr[:2] == ["cfg", "("] and production_cfg(attr[2:-1]) is False
            )
            index = end + 1
        return index, test_only

    def skip_item(index: int, end: int) -> int:
        # Only `use`, `static`, `let`, `extern crate`, and value `const` are semicolon-terminated
        # even if they contain braces; `extern "C" fn ... {}` and `extern "C" { ... }` end at `}`.
        semicolon_item = (
            tokens[index] in {"use", "static", "let"}
            or (tokens[index] == "extern" and tokens[index + 1:index + 2] == ["crate"])
            or (tokens[index] == "const" and tokens[index + 1:index + 2] not in (["fn"], ["unsafe"]))
        )
        while index < end and tokens[index] not in {";", ","}:
            if index in groups:
                if tokens[index] == "{" and not semicolon_item:
                    return groups[index] + 1
                index = groups[index]
            index += 1
        return index + 1

    def scan(start: int, end: int, test_only: bool = False) -> None:
        index, inner_test = attributes(start, ["#", "!", "["])
        test_only |= inner_test
        while index < end:
            index, item_test = attributes(index, ["#", "["])
            if index >= end:
                break
            head = index
            vis_is_pub = False
            if tokens[head] == "pub":
                vis_is_pub = True
                head += 1
                if tokens[head:head + 1] == ["("]:
                    # pub(crate) / pub(super) / pub(in ...) are not public API exports.
                    vis_is_pub = False
                    head = groups[head] + 1
            if head + 2 < end and tokens[head] == "mod" and tokens[head + 2] == "{" and (head + 2) in groups:
                scan(head + 3, groups[head + 2], test_only or item_test)
                index = groups[head + 2] + 1
                continue
            if item_test:
                index = skip_item(head, end)
                continue
            if test_only:
                index += 1
                continue
            if is_fret_core:
                if vis_is_pub and head < end and tokens[head] == "use":
                    semi = head + 1
                    while semi < end and tokens[semi] != ";":
                        semi = groups.get(semi, semi) + 1
                    use_tokens = tokens[head + 1:semi]
                    if "taffy" in use_tokens:
                        msg = (
                            "do not re-export taffy::style::Direction; use fret_core::Direction"
                            if "Direction" in use_tokens
                            else "do not publicly re-export taffy items from fret-core"
                        )
                        violations.append((lexed[index][1], msg))
                    index = min(semi + 1, end)
                    continue
            else:
                if head < end and tokens[head] == "use":
                    semi = head + 1
                    while semi < end and tokens[semi] != ";":
                        semi = groups.get(semi, semi) + 1
                    use_tokens = tokens[head + 1:semi]
                    if "taffy" in use_tokens:
                        violations.append((
                            lexed[index][1],
                            "taffy must remain encapsulated inside crates/fret-core",
                        ))
                        return
                    index = min(semi + 1, end)
                    continue
                token = tokens[index]
                next_tok = tokens[index + 1] if index + 1 < end else ""
                prev_tok = tokens[index - 1] if index > 0 else ""
                if token == "taffy" and (next_tok == "::" or prev_tok == "crate"):
                    violations.append((
                        lexed[index][1],
                        "taffy must remain encapsulated inside crates/fret-core",
                    ))
                    return
            index += 1

    scan(0, len(tokens))
    if not violations:
        return []
    newlines = [match.start() for match in re.finditer("\n", source)]
    return [(bisect_right(newlines, offset) + 1, msg) for offset, msg in violations]


def check_taffy_encapsulation(
    root_manifest: dict,
    sources: dict[Path, str],
    errors: list[str],
    core_manifest: dict | None = None,
    other_manifests: dict[str, dict] | None = None,
) -> None:
    """Ratchet: keep taffy encapsulated inside fret-core with no '=' exact pin, no unused features, and zero external taffy:: leakage."""
    taffy_dep = root_manifest.get("workspace", {}).get("dependencies", {}).get("taffy")
    if isinstance(taffy_dep, str):
        errors.append(
            "Cargo.toml: taffy must be declared as a table with default-features = false (shorthand enables default features)"
        )
        version = taffy_dep
    elif isinstance(taffy_dep, dict):
        version = taffy_dep.get("version", "")
        if taffy_dep.get("default-features", True):
            errors.append("Cargo.toml: taffy must set default-features = false")
        forbidden_features = sorted(set(taffy_dep.get("features", [])) & {"taffy_tree", "block_layout"})
        if forbidden_features:
            errors.append(f"Cargo.toml: taffy must exclude unused features {forbidden_features}")
    else:
        version = ""
    if not version or _taffy_version_has_exact_pin(version):
        errors.append(
            f"Cargo.toml: taffy must use a normal semver requirement (not an exact '=' pin), got {version!r}"
        )

    if core_manifest is not None:
        for section, dep_key, spec in _iter_taffy_dep_specs(core_manifest):
            if isinstance(spec, str):
                errors.append(
                    f"crates/fret-core/Cargo.toml ({section}.{dep_key}): taffy must inherit workspace or set default-features = false"
                )
                if _taffy_version_has_exact_pin(spec):
                    errors.append(
                        f"crates/fret-core/Cargo.toml ({section}.{dep_key}): taffy must not use an exact '=' pin, got {spec!r}"
                    )
            elif isinstance(spec, dict):
                if not spec.get("workspace", False) and spec.get("default-features", True):
                    errors.append(
                        f"crates/fret-core/Cargo.toml ({section}.{dep_key}): taffy must set default-features = false"
                    )
                if spec.get("workspace", False) and spec.get("default-features") is True:
                    errors.append(
                        f"crates/fret-core/Cargo.toml ({section}.{dep_key}): taffy must not re-enable default-features"
                    )
                core_ver = spec.get("version", "")
                if core_ver and _taffy_version_has_exact_pin(core_ver):
                    errors.append(
                        f"crates/fret-core/Cargo.toml ({section}.{dep_key}): taffy must not use an exact '=' pin, got {core_ver!r}"
                    )
                core_forbidden = sorted(set(spec.get("features", [])) & {"taffy_tree", "block_layout"})
                if core_forbidden:
                    errors.append(
                        f"crates/fret-core/Cargo.toml ({section}.{dep_key}): taffy must exclude unused features {core_forbidden}"
                    )

    if other_manifests is not None:
        for rel_path, manifest in sorted(other_manifests.items()):
            for section, dep_key, _ in _iter_taffy_dep_specs(manifest):
                if section.endswith("dev-dependencies"):
                    continue
                errors.append(
                    f"{rel_path} ({section}.{dep_key}): direct taffy dependency is allowed only inside crates/fret-core"
                )

    core_dir = (ROOT / "crates" / "fret-core").resolve()
    for path in sorted(sources):
        source = sources[path]
        if "taffy" not in source:
            continue
        report_path = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else str(path)
        for line, message in _scan_taffy_production_violations(source, path.resolve().is_relative_to(core_dir)):
            errors.append(f"{report_path}:{line}: {message}")


def walk_source_roots(roots: tuple[str, ...]) -> Iterator[Path]:
    for root in roots:
        for dirpath, dirnames, filenames in os.walk(ROOT / root):
            dirnames[:] = [name for name in dirnames if name not in SOURCE_SKIP_DIRS]
            for filename in filenames:
                yield Path(dirpath) / filename


def check_taffy_workspace(errors: list[str]) -> None:
    core_manifest = ROOT / "crates" / "fret-core" / "Cargo.toml"
    sources, other_manifests = {}, {}
    for path in walk_source_roots(TAFFY_SCAN_ROOTS):
        if path.suffix == ".rs":
            sources[path] = path.read_text(encoding="utf-8")
        elif path.name == "Cargo.toml" and path != core_manifest:
            other_manifests[path.relative_to(ROOT).as_posix()] = read_manifest(path)
    check_taffy_encapsulation(
        read_manifest(ROOT / "Cargo.toml"), sources, errors,
        core_manifest=read_manifest(core_manifest), other_manifests=other_manifests,
    )


FORBIDDEN_LEGACY_MARKERS: tuple[tuple[str, str], ...] = (
    ("FRETB" + "1", "retired binary container magic"),
    ("FRETB" + "2", "retired binary container magic"),
    ("FRET" + "SYM", "retired binary symbol section magic"),
    ("Route " + "\u03a9", "retired internal design codename"),
    ("omega" + "-spec", "retired internal spec filename"),
)


LEGACY_SCAN_SUFFIXES = {
    ".c", ".cpp", ".fret", ".h", ".hpp", ".html", ".js", ".json", ".md", ".mjs",
    ".py", ".rs", ".scm", ".sh", ".toml", ".ts",
}
LEGACY_DSL_MARKER = re.compile(
    r"\btemplate[ \t]+|@fret-ui/|\bstyle[ \t]*\(|\blayer[ \t]+base\b|@style-facts\b|\$\("
)
RUST_STRING_START = re.compile(r'(?:[bc]?r#*|[bc])?"')
SCRIPT_STRING = re.compile(r"""`(?:\\[\s\S]|[^`\\])*`|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'""")


def collect_legacy_sources() -> dict[Path, str]:
    excluded = {
        (ROOT / "tools" / "check_boundaries.py").resolve(),
        (ROOT / "tools" / "test_check_boundaries.py").resolve(),
    }
    return {
        path: path.read_text(encoding="utf-8", errors="ignore")
        for path in walk_source_roots(LEGACY_SOURCE_ROOTS)
        if path.suffix in LEGACY_SCAN_SUFFIXES and path.resolve() not in excluded
    }


def check_no_legacy_artifacts(sources: dict[Path, str], errors: list[str]) -> None:
    """Ratchet: forbid retired pre-v1 container magics and internal codenames from re-entering the repo."""
    for path in sorted(sources):
        report_path = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else str(path)
        for lineno, line in enumerate(sources[path].splitlines(), 1):
            for marker, reason in FORBIDDEN_LEGACY_MARKERS:
                if marker in line:
                    errors.append(f"{report_path}:{lineno}: forbidden legacy marker {marker!r} ({reason})")


def check_no_legacy_dsl(sources: dict[Path, str], errors: list[str]) -> None:
    """Keep shipped Fret modules, manifests, and embedded sources on the v1 syntax."""
    roots = tuple(ROOT / directory for directory in V1_DSL_ROOTS)
    for path, source in sorted(sources.items()):
        if not any(path.is_relative_to(root) for root in roots):
            continue
        if not LEGACY_DSL_MARKER.search(source):
            continue
        if path.suffix == ".rs":
            fragments = (
                (token, offset + (2 if source.startswith("r#", offset) else 0))
                for token, offset in rust_tokens(source)
                if RUST_STRING_START.match(source, offset)
            )
        elif path.suffix == ".fret" or path.name == "fret.toml":
            fragments = ((source, 0),)
        elif path.suffix in {".js", ".mjs", ".ts"}:
            fragments = ((match[0], match.start()) for match in SCRIPT_STRING.finditer(source))
        else:
            continue
        for fragment, offset in fragments:
            for match in LEGACY_DSL_MARKER.finditer(fragment):
                line = source.count("\n", 0, offset + match.start()) + 1
                marker = match[0].rstrip()
                errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: forbidden v0 DSL marker {marker!r}. Use @fret(1) syntax.")


OPERATOR_MODE_PREFIXES = ("ARITH_", "COLOR_", "GRADIENT_", "SIZE_")
# The old scalar VM table dropped ARITH_ from its arithmetic mode names.
BARE_ARITHMETIC_MODES = frozenset(
    "ADD SUB MUL DIV REM NEG NOT LT LE GT GE RATIO MIN MAX ABS ROUND FLOOR CEIL SIN COS ATAN2 "
    "NUMBER PCT CONCAT LENGTH_TO_SIZE LENGTH_TO_TRACK LERP INVERSE_LERP REMAP".split()
)
OTHER_OPERATOR_MODES = frozenset({
    "ARITH_AND", "ARITH_OR", "ARITH_SIZE_BASE", "ARITH_SIZE_END",
    "FMT_PRECISION_FLAG", "FMT_MAX_PRECISION",
})
OPERATOR_MODE_CANDIDATE = re.compile(
    r"\b(?:" + "|".join(
        [prefix + r"\w*" for prefix in OPERATOR_MODE_PREFIXES]
        + sorted(BARE_ARITHMETIC_MODES | OTHER_OPERATOR_MODES)
    ) + r")\b"
)


def raw_syntax_kind_casts(tokens: list[str]) -> Iterator[int]:
    """Find casts of CST kind calls, enum variants, and local kind bindings."""
    kinds = {"SyntaxKind"}
    for index, token in enumerate(tokens):
        if token == "SyntaxKind" and tokens[index + 1:index + 2] == ["as"]:
            alias = tokens[index + 2:index + 3]
            if alias != ["u16"]:
                kinds.update(alias)
        if token == "type" and tokens[index + 2:index + 4] == ["=", "SyntaxKind"]:
            kinds.add(tokens[index + 1])

    openings = {end: start for start, end in rust_groups(tokens).items()}
    values = set()

    def is_kind_operand(end: int) -> bool:
        while end in openings and tokens[end] == ")":
            start = openings[end]
            if start >= 2 and tokens[start - 2:start] in ([".", "kind"], ["::", "kind"]):
                return True
            if start and tokens[start - 1].isidentifier() and tokens[start - 1] != "return":
                return False
            end -= 1
        if end < 0:
            return False
        if end >= 2 and tokens[end - 1] == "::":
            return tokens[end - 2] in kinds
        return tokens[end] in values and (end == 0 or tokens[end - 1] != ".")

    for index, token in enumerate(tokens):
        if token == ":" and index and any(kind in kinds for kind in tokens[index + 1:index + 2]):
            values.add(tokens[index - 1])
        if token == "=" and index >= 2 and tokens[index - 2] in {"let", "mut"}:
            end = next((i for i in range(index + 1, len(tokens)) if tokens[i] == ";"), None)
            if end is not None and is_kind_operand(end - 1):
                values.add(tokens[index - 1])
        if token == "as" and tokens[index + 1:index + 2] == ["u16"] and is_kind_operand(index - 1):
            yield index


def check_compiled_abi_sources(sources: dict[Path, str], errors: list[str]) -> None:
    loader = ROOT / "crates" / "fret-loader"
    emit = ROOT / "crates" / "fret-compiler" / "src" / "emit"
    canonical = [token for token, _ in rust_tokens(sources.get(loader / "src" / "expr_dag.rs", ""))]
    mode_names = OTHER_OPERATOR_MODES | {
        name for token, name in zip(canonical, canonical[1:])
        if token == "const" and name.startswith(OPERATOR_MODE_PREFIXES)
    }
    for path, source in sorted(sources.items()):
        if path.suffix != ".rs" or path.is_relative_to(loader):
            continue
        in_emit = path == emit.with_suffix(".rs") or path.is_relative_to(emit)
        has_modes = "const" in source and OPERATOR_MODE_CANDIDATE.search(source) is not None
        if not (in_emit or has_modes):
            continue
        lexed = list(rust_tokens(source))
        tokens = [token for token, _ in lexed]
        report_path = path.relative_to(ROOT).as_posix()
        if in_emit:
            for cast in raw_syntax_kind_casts(tokens):
                line = source.count("\n", 0, lexed[cast][1]) + 1
                errors.append(f"{report_path}:{line}: raw SyntaxKind as u16; use explicit v1 ROM or hash tags")
        if has_modes:
            for index, (keyword, name) in enumerate(zip(tokens, tokens[1:])):
                if keyword == "const" and (
                    name in mode_names or (
                        tokens[index + 2:index + 4] == [":", "u16"]
                        and (name.startswith(OPERATOR_MODE_PREFIXES) or name in BARE_ARITHMETIC_MODES)
                    )
                ):
                    line = source.count("\n", 0, lexed[index][1]) + 1
                    errors.append(f"{report_path}:{line}: {name} redefines a DAG mode; use fret_loader::expr_dag")


def main() -> int:
    cargo = CargoQueries()
    errors: list[str] = []
    print("Fret Layering & Boundary Report:")
    for manifest, allowed in (
        ("Cargo.toml", ALLOWED_INTERNAL_DEPS),
        ("kits/Cargo.toml", KIT_DEPS),
        (
            "fuzz/Cargo.toml",
            {
                "fret-fuzz": {
                    "fret-a11y",
                    "fret-compiler",
                    "fret-core",
                    "fret-cpu",
                    "fret-data",
                    "fret-loader",
                    "fret-render",
                    "fret-syntax",
                    "fret-test",
                    "fret-tooling",
                }
            },
        ),
    ):
        try:
            check_workspace(cargo, manifest, allowed, errors)
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            errors.append(f"{manifest}: could not check workspace dependencies: {error}")

    check_compiler_leakage(cargo, errors)
    check_cpu_host(cargo, errors)
    host = ROOT / "crates" / "fret-host" / "src"
    check_host_sources({path: path.read_text(encoding="utf-8") for path in host.rglob("*.rs")}, errors)
    base = ROOT / "crates" / "fret-base" / "src"
    base_sources = {path: path.read_text(encoding="utf-8") for path in base.rglob("*.rs")}
    check_base_seat_hygiene(base_sources, errors)
    check_implicit_primary({
        **base_sources,
        **{path: path.read_text(encoding="utf-8")
           for src in (ROOT / "kits").glob("*/src") for path in src.rglob("*.rs")},
    }, errors)
    check_src_packaging(errors)
    check_module_path_boundaries(errors)
    check_base_floating(base_sources, errors)
    check_taffy_workspace(errors)
    check_official_library_facades(errors)
    check_official_library_externs(errors)
    legacy_sources = collect_legacy_sources()
    check_hardened_seams(legacy_sources, errors)
    check_public_dependency_types(legacy_sources, errors)
    check_no_legacy_artifacts(legacy_sources, errors)
    check_no_legacy_dsl(legacy_sources, errors)
    check_compiled_abi_sources(legacy_sources, errors)

    # Enforce explicit allowlisted built-in WGSL manifest in fret-wgpu (ADR-0002 / ADR-0022)
    wgpu_root = ROOT / "crates" / "fret-wgpu"
    extensions = (".wgsl", ".wesl")
    actual_wgsl = {
        path.relative_to(wgpu_root).as_posix()
        for extension in extensions
        for path in wgpu_root.rglob(f"*{extension}")
    }
    unregistered_wgsl = sorted(actual_wgsl - BUILTIN_WGSL_MANIFEST)
    missing_wgsl = sorted(BUILTIN_WGSL_MANIFEST - actual_wgsl)
    wgsl_status = "OK" if not unregistered_wgsl and not missing_wgsl else "FAILED"
    print(f"  {'WGSL manifest':16s}  {len(actual_wgsl):2d} files [{wgsl_status}]")
    for extension in extensions:
        unregistered = [path for path in unregistered_wgsl if path.endswith(extension)]
        missing = [path for path in missing_wgsl if path.endswith(extension)]
        if unregistered:
            errors.append(
                f"fret-wgpu has unregistered {extension} files {unregistered}; "
                "register universal primitives in BUILTIN_WGSL_MANIFEST and ADR-0022, "
                "or use CustomMaterial / RenderSlot for stylized effects"
            )
        if missing:
            errors.append(f"BUILTIN_WGSL_MANIFEST lists missing {extension} files {missing}")

    if errors:
        print("\nBoundary checks FAILED:", file=sys.stderr)
        for err in dict.fromkeys(errors):
            print(f"  - {err}", file=sys.stderr)
        return 1

    print("\nAll Fret layering and boundary checks passed.")
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--self-test", action="store_true", help="run synthetic runtime source checks")
    raise SystemExit(self_test() if parser.parse_args().self_test else main())
