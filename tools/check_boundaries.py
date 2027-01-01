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
from collections.abc import Callable, Container, Iterator, Mapping, MutableMapping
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

PUBLISHABLE_CRATE_ROOTS = ("crates", "kits", "ffi", "bridges", "platform")
LEGACY_SOURCE_ROOTS = (
    *PUBLISHABLE_CRATE_ROOTS, "docs", "tools", "registries", "examples",
    "site", "benches", "editors", "fuzz", ".agents",
)
TAFFY_SCAN_ROOTS = (
    *PUBLISHABLE_CRATE_ROOTS, "benches", "examples", "site/wasm-demos", "fuzz",
)
MODULE_PATH_ROOTS = (*PUBLISHABLE_CRATE_ROOTS, "examples", "fuzz")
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


PLATFORM_ADAPTER_TARGETS = {
    f"fret-platform-{os_name}": f'cfg(target_os = "{os_name}")'
    for os_name in ("windows", "macos", "linux")
}
PLATFORM_ADAPTER_CRATES = set(PLATFORM_ADAPTER_TARGETS)
AUDITED_FFI_ADAPTERS = {"fret-platform-windows", "fret-platform-macos"}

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
    "fret-a11y": {"fret-core"},
    "fret-driver": {"fret-base", "fret-core", "fret-cpu", "fret-data", "fret-render", "fret-wgpu"},
    **{name: set() for name in PLATFORM_ADAPTER_CRATES},
    "fret-host": {
        "fret-a11y",
        "fret-base",
        "fret-core",
        "fret-cpu",
        "fret-data",
        "fret-devtools",
        "fret-dockspace",
        "fret-driver",
        *PLATFORM_ADAPTER_CRATES,
        "fret-render",
        "fret-wgpu",
    },
}

ALLOWED_INTERNAL_DEPS["fret"] = set(ALLOWED_INTERNAL_DEPS) - PLATFORM_ADAPTER_CRATES

KIT_DEPS: dict[str, set[str]] = {
    "fret-bindgen": {"fret-data"},
    "fret-cli": {
        "fret-a11y", "fret-base", "fret-bindgen", "fret-core", "fret-cpu", "fret-data",
        "fret-render", "fret-tooling", "fret-ui-assets", "fret-wgpu",
    },
    "fret-datetime": {"fret-base", "fret-core", "fret-data", "fret-render"},
    "fret-derive": set(),
    "fret-dockspace": {"fret-base", "fret-core", "fret-data", "fret-render"},
    "fret-dopesheet": {"fret-base", "fret-canvas", "fret-core", "fret-data", "fret-render"},
    "fret-rich-editor": {"fret-rich-doc", "fret-editor", "fret-core", "fret-render"},
    "fret-rich-doc": {"fret-editor-core"},
    "fret-editor-core": set(),
    "fret-editor-ai": {"fret-editor-core", "fret-editor-diff", "fret-editor", "fret-core", "fret-render"},
    "fret-editor-diff": {"fret-editor-core", "fret-editor", "fret-core", "fret-render"},
    "fret-editor-lsp": {"fret-editor-core", "fret-editor", "fret-render"},
    "fret-editor-treesitter": {"fret-editor-core"},
    "fret-editor": {"fret-editor-core", "fret-core", "fret-render"},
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

HOST_RAW_OS_DEPS = {
    "objc2", "objc2-app-kit", "objc2-foundation", "kqueue",
    "windows", "windows-core", "windows-sys", "windows-registry", "winsafe", "clipboard-win",
    "wl-clipboard-rs", "x11rb", "zbus",
}

PROC_MACRO_DEPS = {"syn", "quote", "proc-macro2"}
HOST_DEPS = {
    "winit", "wgpu", "accesskit", "accesskit_winit", "accesskit_xplat", "notify", "arboard",
    "wasm-bindgen", "web-sys", "softbuffer", "fonttide",
} | HOST_RAW_OS_DEPS

HOSTLESS_RUNTIME = {
    "fret-syntax",
    "fret-loader",
    "fret-compiler",
    "fret-render", "fret-core", "fret-cpu", "fret-data", "fret-dockspace", "fret-dopesheet", "fret-base", "fret-canvas",
    "fret-inspector", "fret-devtools", "fret-datetime", "fret-fluent", "fret-game", "fret-graph",
    "fret-rich-doc", "fret-rich-editor", "fret-editor-core", "fret-editor", "fret-editor-ai", "fret-editor-diff", "fret-editor-lsp", "fret-editor-treesitter", "fret-grid", "fret-table", "fret-timeline",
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
    "fret-dockspace": {"dockspace", "dockspace_chrome", "dockspace_host", "serde", "thiserror"},
    "fret-dopesheet": {"dopesheet", "rustc-hash", "smallvec", "smol_str", "thiserror"},
    "fret-editor": set(),
    "fret-rich-editor": set(),
    "fret-rich-doc": {"pulldown-cmark", "unicode-segmentation", "smallvec", "smol_str", "thiserror", "serde", "serde_json"},
    "fret-editor-core": {"unicode-segmentation"},
    "fret-editor-ai": set(),
    "fret-editor-diff": {"unicode-segmentation"},
    "fret-editor-lsp": {"ls-types", "serde", "serde_json", "thiserror"},
    "fret-editor-treesitter": {"tree-sitter", "tree-sitter-fret", "streaming-iterator"},
    "fret-driver": {"pollster", "raw-window-handle", "thiserror", "web-time", "wgpu"},
    "fret-graph": {"jellyflow", "rustc-hash", "smol_str"},
    "fret-lsp": {"dunce", "serde_json", "tempfile", "tokio", "tower-lsp-server"},
    "fret-platform-windows": {"windows", "winsafe", "clipboard-win", "windows-registry"},
    "fret-platform-macos": {"kqueue", "objc2", "objc2-foundation", "objc2-app-kit", "raw-window-handle"},
    "fret-platform-linux": {"wl-clipboard-rs", "x11rb", "zbus"},
    "fret-table": {"gridloom-core", "serde", "thiserror"},
    "fret-tooling": {"serde", "serde_json", "sha2", "thiserror", "toml"},
    "fret-wgpu": {"bytemuck", "etagere", "png", "pollster", "rustc-hash", "swash", "thiserror", "vello_gpu", "wgpu"},
}

FEATURE_FREE_HEADLESS_DEPS = {"fret-graph": "jellyflow", "fret-table": "gridloom-core"}

DOCKSPACE_PACKAGES = {"dockspace", "dockspace_chrome", "dockspace_host"}
DOCKSPACE_OWNERS = {Path("crates/fret-host/Cargo.toml"), Path("kits/fret-dockspace/Cargo.toml")}
BANNED_PACKAGES = {"chrono", "fret-dock"}
MINIMAL_ROOTS = {
    "fret",
    "fret-syntax", "fret-loader", "fret-core", "fret-data", "fret-base", "fret-render", "fret-cpu",
    "fret-dockspace", "fret-dopesheet", "fret-datetime", "fret-rich-editor", "fret-editor", "fret-game", "fret-graph", "fret-timeline",
}
CI_TARGETS = (
    "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc", "aarch64-apple-darwin", "wasm32-unknown-unknown",
)
COMPILER_FREE_ROOTS = {
    "Cargo.toml": {"fret-data", "fret-base", "fret-driver", "fret-devtools", "fret-inspector"},
    "kits/Cargo.toml": {
        "fret-fluent", "fret-dockspace", "fret-dopesheet", "fret-editor", "fret-rich-editor", "fret-grid", "fret-table", "fret-datetime", "fret-game",
        "fret-graph", "fret-timeline", "fret-ui-assets",
    },
    "ffi/fret-ffi/Cargo.toml": {"fret-ffi"},
}
COMPILER_DEPS = {"fret-compiler", "fret-syntax", "toml"}
ENGINE_FAMILIES = {"bevy", "godot", "gdnative"}
LSP_FORBIDDEN = {"winit", "fret-host", "fret-driver", "fret-wgpu", "fret-cpu", "fret-a11y"} | PLATFORM_ADAPTER_CRATES
LSP_FORBIDDEN_FAMILIES = {"wgpu", "accesskit"}
MINIMAL_FORBIDDEN = {
    "fret-host", "fret-driver", "fret-wgpu", "fret-a11y", "softbuffer", "raw-window-handle",
    "naga", "ash", "metal", "objc2-app-kit", "objc2-foundation", "kqueue", "objc2-ui-kit", "objc2-metal", "glow",
    "arboard", "clipboard-win", "wl-clipboard-rs", "notify", "zbus", "fonttide",
} | PLATFORM_ADAPTER_CRATES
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
AMBIENT_METHODS = {
    "elapsed", "exists", "is_file", "is_dir", "metadata", "symlink_metadata",
    "canonicalize", "read_dir", "try_exists",
}
RUNTIME_API = re.compile(r"\b(?:Instant|SystemTime|fs|" + "|".join(sorted(AMBIENT_METHODS)) + r")\b")


def source_tokens(
    source: str, pattern: re.Pattern[str], position: int = 0, *, include_docs: bool = False,
) -> Iterator[tuple[str, int]]:
    while (match := pattern.search(source, position)) is not None:
        position = match.end()
        if match.lastgroup == "line":
            if include_docs and match[0].startswith(("///", "//!")) and not match[0].startswith("////"):
                yield match[0], match.start()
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
        if match.lastgroup == "format":
            position = fret_format_end(source, position)
        yield source[match.start():position], match.start()


class _RawIdentifier(str):
    """Compare by canonical name while retaining whether a keyword was escaped."""


def rust_tokens(source: str, *, include_docs: bool = False) -> Iterator[tuple[str, int]]:
    for token, offset in source_tokens(source, RUST_TOKEN, include_docs=include_docs):
        if token.startswith("r#") and token[2:].isidentifier():
            token = _RawIdentifier(token[2:])
        yield token, offset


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
    "crates/fret-canvas/src/gpu/mod.rs": ("CanvasMaterials",),
    "crates/fret-core/src/input/mod.rs": ("DispatchOptions", "InputResponse"),
    "crates/fret-core/src/input/gamepad.rs": ("AxisSettings",),
    "crates/fret-render/src/visual.rs": ("QuadDecoration",),
    "crates/fret-loader/src/admission.rs": ("AdmissionLimits", "MountProfile"),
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
    "kits/fret-dopesheet/src/paint.rs": ("DopesheetGpuConfig",),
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
PLATFORM_PRIVATE_OS_DEPS = frozenset(name.replace("-", "_") for name in HOST_RAW_OS_DEPS)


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
    private_deps: Container[str] = PRIVATE_API_DEPENDENCIES,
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
                if name in private_deps:
                    origin = name
                elif name in aliases and aliases[name][1]:
                    origin = aliases[name][0]
            if origin is not None:
                visit(seg_start + 2, seg_end, origin, name)
        elif dependency is not None or parts[0] in private_deps or (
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
                if head in private_deps:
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


def public_dependency_uses(
    source: str,
    private_deps: Container[str] = PRIVATE_API_DEPENDENCIES,
    *,
    check_trait_impls: bool = False,
) -> Iterator[tuple[int, str]]:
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

    def skip_test_item(index: int, end: int) -> int:
        semicolon_item = tokens[index] in {"use", "static", "let"} or (
            tokens[index] == "const" and tokens[index + 1:index + 2] not in (["fn"], ["unsafe"], ["extern"])
        )
        if not semicolon_item and tokens[index] in {
            "impl", "fn", "struct", "enum", "trait", "union", "type", "extern", "const", "unsafe", "async",
        }:
            delimiter = rust_decl_end(tokens, groups, index, {"{", ";"})
            return min(groups.get(delimiter, delimiter) + 1, end)
        while index < end and tokens[index] not in {";", ",", "}", ")", "]"}:
            if index in groups:
                if tokens[index] == "{" and not semicolon_item:
                    return groups[index] + 1
                index = groups[index]
            index += 1
        return index if index < end and tokens[index] in {"}", ")", "]"} else index + 1

    def collect_scope_items(start: int, end: int) -> tuple[list[tuple[int, int]], set[str], dict[str, tuple[str, bool]]]:
        uses: list[tuple[int, int]] = []
        local_types: set[str] = set()
        extern_aliases: dict[str, tuple[str, bool]] = {}
        index = start
        item_test = False
        while index < end:
            tok = tokens[index]
            if tok == "#" and tokens[index + 1:index + 2] in (["["], ["!"]):
                bracket = index + 1 if tokens[index + 1] == "[" else index + 2
                attr_end = groups.get(bracket, bracket)
                attr = tokens[bracket + 1:attr_end]
                is_test_attr = attr == ["test"] or (
                    attr[:2] == ["cfg", "("] and production_cfg(attr[2:-1]) is False
                )
                if tokens[index + 1] == "!" and is_test_attr:
                    return [], set(), {}
                if tokens[index + 1] == "[":
                    item_test |= is_test_attr
                index = attr_end + 1
                continue
            head = index
            if tok == "pub":
                _, head = is_public_vis(index)
            if head >= end:
                break
            if item_test:
                item_test = False
                index = skip_test_item(head, end)
                continue
            kind = tokens[head]
            if kind == "use":
                stop = rust_decl_end(tokens, groups, head + 1, {";", "}"})
                uses.append((head + 1, stop))
                index = stop + 1
                continue
            if kind == "extern" and tokens[head + 1:head + 2] == ["crate"] and head + 2 < end:
                stop = rust_decl_end(tokens, groups, head + 2, {";", "}"})
                crate_name = tokens[head + 2]
                if crate_name in private_deps:
                    alias = tokens[head + 4] if tokens[head + 3:head + 4] == ["as"] and head + 4 < stop else crate_name
                    if alias != "_":
                        extern_aliases[alias] = (crate_name, True)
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
        return uses, local_types, extern_aliases

    def scan_scope(
        start: int,
        end: int,
        inherited_aliases: dict[str, tuple[str, bool]],
        inherited_globs: set[str],
    ) -> None:
        aliases = dict(inherited_aliases)
        globs = set(inherited_globs)
        uses, local_types, extern_aliases = collect_scope_items(start, end)
        aliases.update(extern_aliases)
        for _ in range(len(uses) + 1):
            changed = False
            for u_start, u_end in uses:
                if parse_use_into(tokens, groups, u_start, u_end, aliases, globs, private_deps):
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
                    if dependency in private_deps and (
                        reexport or not module or tokens[idx + 1:idx + 2] == ["::"]
                    ):
                        found.add(dependency)
                    continue
                if name in private_deps and (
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

        def item_kind(d_start: int, limit: int) -> tuple[str, int]:
            pos = d_start
            while pos < limit:
                tok = tokens[pos]
                if tok in {"unsafe", "async", "default"}:
                    pos += 1
                elif tok == "const" and tokens[pos + 1:pos + 2] in (["fn"], ["unsafe"], ["extern"]):
                    pos += 1
                elif tok == "extern" and tokens[pos + 1:pos + 2] != ["crate"]:
                    pos += 1
                    if pos < limit and tokens[pos].startswith('"'):
                        pos += 1
                else:
                    break
            return (tokens[pos] if pos < limit else ""), pos

        def declaration(d_start: int) -> tuple[int, set[str]]:
            kind, k_pos = item_kind(d_start, end)
            reexport = kind == "use" or tokens[k_pos:k_pos + 2] == ["extern", "crate"]
            stops = {";", "}"} if reexport else {"{", "}", ";", ",", ")"}
            if kind in {"struct", "union"}:
                stops.add("(")  # Tuple fields have their own visibility.
            if kind in {"const", "static"} and tokens[k_pos + 1:k_pos + 2] != ["fn"]:
                stops.add("=")
            d_end = rust_decl_end(tokens, groups, d_start, stops)
            skip_name = kind in {"struct", "enum", "trait", "type", "union", "fn", "const", "static", "mod"}
            found = referenced(k_pos, d_end, reexport, skip_name)
            if d_end in groups and kind == "enum":
                found.update(referenced(d_end + 1, groups[d_end], False, False))
            if d_end in groups and kind == "trait":
                t_idx = d_end + 1
                while t_idx < groups[d_end]:
                    t_kind, _ = item_kind(t_idx, groups[d_end])
                    if t_kind in {"fn", "type", "const"}:
                        t_idx, dependencies = declaration(t_idx)
                        found.update(dependencies)
                    t_idx = groups.get(t_idx, t_idx) + 1
            return d_end, found

        index = start
        item_test = False
        while index < end:
            tok = tokens[index]
            if tok == "#" and tokens[index + 1:index + 2] in (["["], ["!"]):
                bracket = index + 1 if tokens[index + 1] == "[" else index + 2
                attr_end = groups.get(bracket, bracket)
                attr = tokens[bracket + 1:attr_end]
                is_test_attr = attr == ["test"] or (
                    attr[:2] == ["cfg", "("] and production_cfg(attr[2:-1]) is False
                )
                if tokens[index + 1] == "!" and is_test_attr:
                    return
                if tokens[index + 1] == "[":
                    item_test |= is_test_attr
                index = attr_end + 1
                continue
            is_pub, head = is_public_vis(index)
            if head >= end:
                break
            kind, k_pos = item_kind(head, end)
            if item_test:
                item_test = False
                index = skip_test_item(head, end)
                continue
            if kind == "mod":
                stop = rust_decl_end(tokens, groups, head, {";", "{"})
                if stop < end and tokens[stop] == "{" and stop in groups:
                    # Inline `mod name { ... }` starts a fresh Rust module scope (no inherited imports).
                    scan_scope(stop + 1, groups[stop], {}, set())
                    index = groups[stop] + 1
                else:
                    index = stop + 1
                continue
            if kind == "impl":
                stop = rust_decl_end(tokens, groups, head, {";", "{"})
                if check_trait_impls and "for" in tokens[k_pos:stop]:
                    for dependency in sorted(referenced(k_pos, stop, False, False)):
                        hits.append((source.count("\n", 0, lexed[index][1]) + 1, dependency))
                if stop < end and tokens[stop] == "{" and stop in groups:
                    # Recurse into impl blocks so inherent `pub fn`/`pub const`/`pub type` items are checked.
                    scan_scope(stop + 1, groups[stop], aliases, globs)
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
                    f_test = False
                    while f_idx < f_end:
                        if tokens[f_idx] == "#" and tokens[f_idx + 1:f_idx + 2] == ["["]:
                            attr_end = groups.get(f_idx + 1, f_idx + 1)
                            attr = tokens[f_idx + 2:attr_end]
                            f_test |= attr == ["test"] or (
                                attr[:2] == ["cfg", "("] and production_cfg(attr[2:-1]) is False
                            )
                            f_idx = attr_end + 1
                            continue
                        if f_test:
                            f_test = False
                            f_idx = skip_test_item(f_idx, f_end)
                            continue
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
            if kind in {"fn", "struct", "enum", "trait", "union"}:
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


def check_platform_public_os_types(sources: Mapping[Path, str], errors: list[str]) -> None:
    """Ratchet: platform adapter crates must not expose raw OS dependency types in public APIs."""
    for path, source in sorted(sources.items()):
        if path.suffix != ".rs" or not path.is_relative_to(ROOT / "platform"):
            continue
        if not any(name in source for name in PLATFORM_PRIVATE_OS_DEPS):
            continue
        for line, dependency in public_dependency_uses(
            source, PLATFORM_PRIVATE_OS_DEPS, check_trait_impls=True,
        ):
            errors.append(
                f"{path.relative_to(ROOT).as_posix()}:{line}: keep raw OS dependency {dependency} out of public platform API declarations"
            )


def _split_top_level_commas(tokens: list[str]) -> list[list[str]]:
    parts: list[list[str]] = []
    depth = 0
    start = 0
    for idx, tok in enumerate(tokens):
        if tok in {"(", "[", "{"}:
            depth += 1
        elif tok in {")", "]", "}"}:
            depth -= 1
        elif tok == "," and depth == 0:
            if start < idx:
                parts.append(tokens[start:idx])
            start = idx + 1
    if start < len(tokens):
        parts.append(tokens[start:])
    return parts


def _missing_docs_lint_items(attr: list[str], *, levels: set[str]) -> list[str]:
    """Return offending or matching lint names from an attribute token list (unwrapping cfg_attr)."""
    if len(attr) < 3 or attr[1] != "(" or attr[-1] != ")":
        return []
    head = attr[0]
    inner = attr[2:-1]
    if head == "cfg_attr":
        args = _split_top_level_commas(inner)
        if len(args) < 2 or production_cfg(args[0]) is False:
            return []
        hits: list[str] = []
        for nested in args[1:]:
            hits.extend(_missing_docs_lint_items(nested, levels=levels))
        return hits
    if head not in levels:
        return []
    found: list[str] = []
    for entry in _split_top_level_commas(inner):
        if "=" in entry:
            continue
        lint_name = "".join(entry)
        leaf = entry[-1] if entry else ""
        if leaf == "missing_docs" or lint_name == "warnings":
            found.append(f"{head}({lint_name})")
    return found


def has_crate_missing_docs_lint(source: str) -> bool:
    """Return True if the crate root enables unconditional built-in #![warn/deny/forbid(missing_docs)]."""
    lexed = list(rust_tokens(source))
    tokens = [token for token, _ in lexed]
    groups = rust_groups(tokens)
    index = 0
    while index + 2 < len(tokens) and tokens[index:index + 3] == ["#", "!", "["]:
        bracket = index + 2
        end = groups.get(bracket)
        if end is None:
            break
        attr = tokens[bracket + 1:end]
        if len(attr) >= 3 and attr[0] in {"warn", "deny", "forbid"} and attr[1] == "(" and attr[-1] == ")":
            for entry in _split_top_level_commas(attr[2:-1]):
                if entry == ["missing_docs"]:
                    return True
        index = end + 1
    return False


def missing_docs_suppression_lines(source: str) -> list[tuple[int, str]]:
    """Return (line, attr) for any production allow/expect of missing_docs or warnings."""
    if not any(marker in source for marker in ("missing_docs", "warnings")):
        return []
    lexed = list(rust_tokens(source))
    tokens = [token for token, _ in lexed]
    groups = rust_groups(tokens)
    violations: list[tuple[int, str]] = []

    def skip_item(index: int, end: int) -> int:
        semicolon_item = tokens[index] in {"use", "static", "let"} or (
            tokens[index] == "const" and tokens[index + 1:index + 2] not in (["fn"], ["unsafe"], ["extern"])
        )
        if not semicolon_item and tokens[index] in {
            "impl", "fn", "struct", "enum", "trait", "union", "type", "extern", "const", "unsafe", "async",
        }:
            delimiter = rust_decl_end(tokens, groups, index, {"{", ";"})
            return min(groups.get(delimiter, delimiter) + 1, end)
        while index < end and tokens[index] not in {";", ",", "}", ")", "]"}:
            if index in groups:
                if tokens[index] == "{" and not semicolon_item:
                    return groups[index] + 1
                index = groups[index]
            index += 1
        return index if index < end and tokens[index] in {"}", ")", "]"} else index + 1

    def collect_attrs(index: int, end: int, marker: list[str]) -> tuple[int, bool, list[tuple[int, list[str]]]]:
        test_only = False
        collected: list[tuple[int, list[str]]] = []
        while index + len(marker) <= end and tokens[index:index + len(marker)] == marker:
            bracket = index + len(marker) - 1
            attr_end = groups.get(bracket)
            if attr_end is None:
                break
            attr = tokens[bracket + 1:attr_end]
            test_only |= attr == ["test"] or (
                attr[:2] == ["cfg", "("] and production_cfg(attr[2:-1]) is False
            )
            collected.append((lexed[index][1], attr))
            index = attr_end + 1
        return index, test_only, collected

    def scan(start: int, end: int, test_only: bool = False) -> None:
        index, inner_test, inner_attrs = collect_attrs(start, end, ["#", "!", "["])
        test_only |= inner_test
        if not test_only:
            for offset, attr in inner_attrs:
                for hit in _missing_docs_lint_items(attr, levels={"allow", "expect"}):
                    violations.append((offset, f"#![{hit}]"))
        while index < end:
            if tokens[index:index + 3] == ["#", "!", "["]:
                index, block_inner_test, block_inner_attrs = collect_attrs(index, end, ["#", "!", "["])
                if not test_only and not block_inner_test:
                    for offset, attr in block_inner_attrs:
                        for hit in _missing_docs_lint_items(attr, levels={"allow", "expect"}):
                            violations.append((offset, f"#![{hit}]"))
                continue
            index, item_test, outer_attrs = collect_attrs(index, end, ["#", "["])
            if index >= end:
                break
            if not test_only and not item_test:
                for offset, attr in outer_attrs:
                    for hit in _missing_docs_lint_items(attr, levels={"allow", "expect"}):
                        violations.append((offset, f"#[{hit}]"))
            head = index
            if tokens[head] == "pub":
                head += 1
                if tokens[head:head + 1] == ["("]:
                    head = groups.get(head, head) + 1
            if head + 2 < end and tokens[head] == "mod":
                body = head + 2
                if tokens[body] == "{" and body in groups:
                    scan(body + 1, groups[body], test_only or item_test)
                    index = groups[body] + 1
                    continue
                if tokens[body] == ";":
                    index = body + 1
                    continue
            if item_test:
                index = skip_item(head, end)
                continue
            index += 1

    scan(0, len(tokens))
    newlines = [match.start() for match in re.finditer("\n", source)] if violations else []
    return [(bisect_right(newlines, offset) + 1, issue) for offset, issue in violations]


PUBLISHABLE_DOC_MANIFESTS = (
    "Cargo.toml",
    "kits/Cargo.toml",
    "editors/tree-sitter-fret/Cargo.toml",
)


def check_publishable_missing_docs(
    cargo: CargoQueries,
    files: SourceFiles,
    errors: list[str],
    *,
    metadata_cache: Mapping[str, dict] | None = None,
    failed_manifests: Container[str] = (),
) -> int:
    """Ratchet: every publishable library crate enforces missing_docs with zero production exemptions."""
    checked = 0
    for manifest in PUBLISHABLE_DOC_MANIFESTS:
        if manifest in failed_manifests:
            continue
        meta = metadata_cache.get(manifest) if metadata_cache is not None else None
        if meta is None:
            try:
                meta = json.loads(cargo.output(
                    "metadata", "--no-deps", "--format-version", "1", "--locked",
                    "--manifest-path", manifest,
                ))
            except (OSError, ValueError, subprocess.CalledProcessError) as error:
                errors.append(f"{manifest}: could not inspect publishable libraries for missing_docs: {error}")
                continue
        members = set(meta.get("workspace_members", ()))
        for pkg in sorted(meta.get("packages", ()), key=lambda item: item["name"]):
            if pkg["id"] not in members:
                continue
            publish = pkg.get("publish")
            if publish is not None and not publish:
                continue
            for target in pkg.get("targets", ()):
                if not (set(target.get("kind", ())) & {"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"}):
                    continue
                raw_src = target.get("src_path")
                if not raw_src:
                    continue
                src_path = Path(raw_src).resolve()
                checked += 1
                rel = src_path.relative_to(ROOT).as_posix() if src_path.is_relative_to(ROOT) else str(src_path)
                root_source = files.read(src_path)
                if not has_crate_missing_docs_lint(root_source):
                    errors.append(
                        f"{rel}: publishable library {pkg['name']} must enable #![warn(missing_docs)] or #![deny(missing_docs)]"
                    )
                tree_sources = files.rust_sources(src_path.parent)
                resolved_sources = {path.resolve(): text for path, text in tree_sources.items()}
                resolved_sources.setdefault(src_path, root_source)
                # Walk reachable production modules starting from src_path so #[cfg(test)] files stay exempt.
                pending = [(src_path, False)]
                visited: set[tuple[Path, bool]] = set()
                production_files: set[Path] = set()
                while pending:
                    current, is_test = pending.pop()
                    if (current, is_test) in visited or current not in resolved_sources:
                        continue
                    visited.add((current, is_test))
                    if not is_test:
                        production_files.add(current)
                    _, children = scan_production_rust_file(
                        current, resolved_sources[current], resolved_sources, lambda *_: None,
                    )
                    for child, child_test in children:
                        pending.append((child, is_test or child_test))
                for prod_file in sorted(production_files):
                    for line, issue in missing_docs_suppression_lines(resolved_sources[prod_file]):
                        prod_rel = prod_file.relative_to(ROOT).as_posix() if prod_file.is_relative_to(ROOT) else str(prod_file)
                        errors.append(
                            f"{prod_rel}:{line}: publishable library {pkg['name']} forbids {issue} in production code"
                        )
    return checked


RustSourceRule = Callable[[Path, list[str], dict[int, int], int], str | None]


def ambient_runtime_api(_path: Path, tokens: list[str], groups: dict[int, int], index: int) -> str | None:
    token = tokens[index]
    suffix = tokens[index + 1:index + 3]
    if suffix == ["::", "now"] and (token in {"Instant", "SystemTime"} or any(
        tokens[i] in {"Instant", "SystemTime"} and tokens[i + 1:i + 3] == ["as", token]
        for i in range(len(tokens))
    )):
        return f"{token}::now"
    # These standard methods take only the receiver. Keep injected calls
    # such as clock.elapsed(sample) and roots.canonicalize(uri) legal.
    if token in AMBIENT_METHODS and index and suffix[:1] == ["("]:
        if tokens[index - 1] == "::" or (tokens[index - 1] == "." and suffix == ["(", ")"]):
            return token
    if token in {"std", "tokio"} and suffix == ["::", "fs"]:
        return f"{token}::fs"
    if token in {"std", "tokio"} and suffix == ["::", "{"]:
        member = index + 3
        while member < groups.get(index + 2, member):
            if tokens[member] == "fs":
                return f"{token}::fs"
            member = groups.get(member, member) + 1
    return None


def scan_production_rust_file(
    path: Path, source: str, files: Container[Path],
    rule: RustSourceRule,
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
            tokens[index] == "const" and tokens[index + 1:index + 2] not in (["fn"], ["unsafe"], ["extern"])
        )
        if not semicolon_item and tokens[index] in {
            "impl", "fn", "struct", "enum", "trait", "union", "type", "extern", "const", "unsafe", "async",
        }:
            # Generics in an item header can contain commas and const-expression braces.
            delimiter = rust_decl_end(tokens, groups, index, {"{", ";"})
            return min(groups.get(delimiter, delimiter) + 1, end)
        while index < end and tokens[index] not in {";", ",", "}", ")", "]"}:
            if index in groups:
                if tokens[index] == "{" and not semicolon_item:
                    return groups[index] + 1
                index = groups[index]
            index += 1
        return index if index < end and tokens[index] in {"}", ")", "]"} else index + 1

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
            if not test_only and not item_test and (diagnostic := rule(path, tokens, groups, index)):
                violations.append((lexed[index][1], diagnostic))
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
            index += 1

    module_dir = path.parent if path.name in {"lib.rs", "main.rs", "mod.rs"} else path.with_suffix("")
    scan(0, len(tokens), module_dir, path.parent)
    newlines = [match.start() for match in re.finditer("\n", source)] if violations else []
    return [(bisect_right(newlines, offset) + 1, api) for offset, api in violations], modules


def scratch_tree_uses(tokens: list[tuple[str, int]]) -> Iterator[int]:
    """Track tree type names and mutable bindings separately from borrowed uses."""
    words = [word for word, _ in tokens]
    aliases = {"UiTree"}
    groups = rust_groups(words)
    memory_modules = {"mem"}
    extractors = set()
    imports = set()
    for i, word in enumerate(words):
        if word == "use":
            end = rust_decl_end(words, groups, i + 1, {";"})
            imports.update(range(i, end))
            for alias, path in _collect_use_bindings(words, groups, i + 1, end):
                if path[-1] == "UiTree":
                    aliases.add(alias)
                elif path in {("std", "mem"), ("core", "mem")}:
                    memory_modules.add(alias)
                elif path[-2:] in {("mem", "take"), ("mem", "replace")}:
                    extractors.add(alias)
    mutable = set()
    for i, (word, pos) in enumerate(tokens):
        if i in imports:
            continue
        if word == "fn" and i + 1 < len(words) and words[i + 1].isidentifier():
            mutable.clear()
        if word in aliases:
            if words[i + 1:i + 2] == ["::"]:
                # Borrowing the result of a constructor still creates a scratch tree.
                yield pos
                continue
            start = i
            while start and words[start - 1] == "::":
                start -= 1
                if not start or not words[start - 1].isidentifier() or words[start - 1] in {"mut", "pub"}:
                    break
                start -= 1
            before = words[max(0, start - 6):start]
            if before[-1:] == ["&"]:
                continue
            if before[-1:] == ["mut"] and "&" in before:
                ref = start - 1 - before[::-1].index("&")
                if ref >= 2 and words[ref - 1] == ":":
                    mutable.add(words[ref - 2])
                continue
            if (words[i + 1:i + 2] == ["{"] or before[-1:] in
                    ([":"], ["="], ["<"], ["("], [","], ["["], ["pub"]) or before[-2:] == ["-", ">"]):
                yield pos
        qualified = i >= 2 and words[i - 1] == "::" and words[i - 2] in memory_modules
        imported = word in extractors and (not i or words[i - 1] not in {".", "::"})
        if (imported or (qualified and word in {"take", "replace"})) and i + 1 in groups:
            args = words[i + 2:groups[i + 1]]
            first = args[:args.index(",")] if "," in args else args
            binding = [t for t in first if t not in {"&", "mut", "*", "(", ")"}]
            if len(binding) == 1 and binding[0] in mutable:
                yield pos


def check_runtime_sources(sources: Mapping[Path, str], errors: list[str]) -> None:
    # Mounted leaves and PaintOverlay borrow host trees. The editor must never own one.
    for path, source in sources.items():
        if not any(path.is_relative_to(ROOT / f"kits/{kit}/src") for kit in ("fret-editor", "fret-rich-editor", "fret-editor-ai", "fret-editor-diff", "fret-editor-lsp")):
            continue
        tokens = list(rust_tokens(source))
        for pos in scratch_tree_uses(tokens):
            line = source.count("\n", 0, pos) + 1
            errors.append(f"{path.relative_to(ROOT)}:{line}: scratch UiTree forbidden in {path.relative_to(ROOT).parts[1]}; borrow host geometry or shape a paragraph")
    if not any(RUNTIME_API.search(source) for source in sources.values()):
        return
    for path, line, api in production_rust_violations(sources, ambient_runtime_api):
        report_path = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else path
        errors.append(f"{report_path}:{line}: {api} is forbidden in hostless runtime source; inject time and assets")


def production_rust_violations(
    sources: Mapping[Path, str], rule: RustSourceRule,
    test_file: Callable[[Path], bool] = lambda _path: False,
    *, markers: tuple[str, ...] = (),
) -> Iterator[tuple[Path, int, str]]:
    scans = {
        str(path): scan_production_rust_file(path, source, sources, rule)
        for path, source in sources.items()
        if not markers or any(marker in source for marker in markers)
    }
    if not any(violations for violations, _ in scans.values()):
        return
    # Only a potential violation needs the rest of the graph to classify test-only modules.
    for path, source in sources.items():
        if str(path) not in scans and re.search(r"mod\b", source):
            scans[str(path)] = scan_production_rust_file(path, source, sources, rule)
    referenced = {str(target) for _, modules in scans.values() for target, _ in modules}
    pending = [key for key in scans.keys() - referenced if not test_file(Path(key))]
    production = set(pending)
    while pending:
        _, modules = scans[pending.pop()]
        for target, test_only in modules:
            key = str(target)
            if not test_only and key in scans and key not in production and not test_file(target):
                production.add(key)
                pending.append(key)
    for path in sorted(map(Path, production)):
        for line, api in scans[str(path)][0]:
            yield path, line, api


RAW_PRESENTATION_METHODS = {
    "open_layer", "open_layer_for_seat", "open_layer_with_command_context",
    "open_portal_overlay", "open_portal_overlay_for_seat", "open_presentation",
    "replace_presentation",
}


def raw_presentation_call(_path: Path, tokens: list[str], _groups: dict[int, int], index: int) -> str | None:
    if tokens[index:index + 4] == ["Layer", "::", "new", "("]:
        return "Layer::new"
    token = tokens[index]
    if (token in RAW_PRESENTATION_METHODS and index > 0
            and tokens[index - 1] in {".", "::"} and tokens[index + 1:index + 2] == ["("]):
        return token
    return None


def check_base_floating(sources: Mapping[Path, str], errors: list[str]) -> None:
    controls = ROOT / "crates" / "fret-base" / "src" / "controls"
    markers = (*RAW_PRESENTATION_METHODS, "Layer")
    for path, line, api in production_rust_violations(sources, raw_presentation_call, markers=markers):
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
    sources: Mapping[Path, str] | None = None,
) -> None:
    """Forbid global `extern` host-key bindings in reusable official library modules.

    Library components must accept data through props rather than binding global
    host keys directly; otherwise downstream app modules hit E207 host-key
    collisions without being able to import the library's `extern` (E109).
    """
    if sources is None:
        sources = _SourceTree()
        for source_manifest, mirror_manifest, _ in OFFICIAL_LIBRARY_FACADES:
            for manifest_rel in (source_manifest, mirror_manifest):
                src_dir = (ROOT / manifest_rel).parent / "src"
                if src_dir.is_dir():
                    for path in sorted(src_dir.rglob("*.fret")):
                        sources[path] = path.read_text(encoding="utf-8")
    for path, content in sorted(sources.items()):
        rel = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else path.as_posix()
        if rel in OFFICIAL_LIBRARY_EXTERN_ALLOWLIST or "extern" not in content:
            continue
        cleaned = strip_fret_comments_and_strings(content)
        for lineno, line in enumerate(cleaned.splitlines(), start=1):
            if LIBRARY_EXTERN_DECL_RE.match(line):
                errors.append(
                    f"{rel}:{lineno}: reusable library module declares global `extern` host binding "
                    "(cross-package E207 collision hazard); pass data through component props instead"
                )


FRET_TOKEN = re.compile(
    r'(?P<line>//[^\n]*)|(?P<block>/\*)|(?P<raw>r(?P<hashes>\#*)")|(?P<format>f")'
    r'|"(?:\\[\s\S]|[^"\\])*"|\w+|::|=>|<=>\??|\.\.\.|\?\.|\?\?|&&|\|\||[=!<>]=|\S'
)
FRET_FORMAT_CHUNK = re.compile(r'\\[\s\S]|\{\{|\}\}|[^"\\{}]+|["{}]')


def fret_format_end(source: str, position: int) -> int:
    while (match := FRET_FORMAT_CHUNK.match(source, position)) is not None:
        position = match.end()
        if match[0] == '"':
            return position
        if match[0] == "{":
            depth = 1
            for token, offset in source_tokens(source, FRET_TOKEN, position):
                depth += (token == "{") - (token == "}")
                if depth == 0:
                    position = offset + 1
                    break
            else:
                break
    return len(source)


def ungrouped_indices(groups: dict[int, int], start: int, end: int) -> Iterator[int]:
    while start < end:
        yield start
        start = groups.get(start, start) + 1


def fret_arguments(tokens: list[str], groups: dict[int, int], opening: int) -> Iterator[tuple[int, int]]:
    end = groups[opening]
    start = opening + 1
    for index in ungrouped_indices(groups, start, end):
        if tokens[index] == ",":
            yield start, index
            start = index + 1
    if start < end:
        yield start, end


FRET_EXPRESSION_CONTINUATIONS = {
    "=", ":", "?", "??", "=>", "<=>", "<=>?", ".", "?.", "&&", "||", "!", "==", "!=",
    "<", "<=", ">=", "+", "-", "*", "/", "%", "if", "match", "in", "key", "emit",
}
FRET_NON_NODE_BLOCKS = {
    "let", "state", "out", "computed", "event", "provide", "consume", "on", "when",
    "override", "command_context", "choreography",
}
FRET_CONTROL_FLOW = {"if", "else", "for", "match"}
FRET_SHELL_TAGS = {"button", "row", "col", "frame"}
FRET_ACTIVATION_CONTROLLERS = {
    "Button", "HoldButton", "Toggle", "Switch", "Checkbox", "Rating",
    "MenuItem", "MenuItemCheckbox", "MenuItemRadio", "InputCapture",
}
FRET_MODAL_CONTROLLERS = {"Dialog", "AlertDialog", "Drawer", "Sheet", "CommandPalette"}
FRET_MODAL_TAGS = {"dialog", "alert_dialog", "drawer", "sheet", "command_palette"}
FRET_SCRIM_TAGS = FRET_SHELL_TAGS | {"stack", "grid", "grid_lanes", "flow"} | FRET_MODAL_TAGS

# Closed set of official headless overlay/compound activation parts that propagate
# upward from compound subcomponents (for example DialogTrigger, DialogClose,
# AlertDialogTrigger, AlertDialogCancel, SheetClose, DrawerClose, CommandItem)
# to an enclosing `wraps headless::*` controller, matching `registry::TRIGGER`,
# `registry::OPTION`, `sortable::SORTABLE_HANDLE`, and
# `crates/fret-base/src/controls/layers/mod.rs::is_layer_close_part`.
FRET_COMPOUND_HEADLESS_PARTS = {"Trigger", "Close", "SafeAction", "AuthoredClose", "SortableHandle", "Option"}

# Existing collection, timeline, and action surfaces, keyed by registry,
# component, tag, and part/handle/key/label. Each entry covers a single node
# across the registry so moving a component between modules preserves the check.
EXISTING_REGISTRY_SHELLS = {
    ("fret-ui-studio", "AssetTile", "col", "option"),
    ("fret-ui-app", "Combobox", "button", "retry"),
    ("fret-ui-app", "DataTable", "button", "column"),
    ("fret-ui-app", "FileDropzone", "button", "target"),
    ("fret-ui-app", "SearchInput", "button", "clear"),
    ("fret-ui-app", "DataTableRowView", "row", "row"),
    ("fret-ui-studio", "AssetPickerRow", "row", "item"),
    ("fret-ui-studio", "OutlinerPoolActionButton", "button", "accessory"),
    ("fret-ui-studio", "PickerButton", "button", "action"),
    ("fret-ui-studio", "ProfilerFlameGraph", "button", "span"),
    ("fret-ui-studio", "StudioDataTableRowView", "row", "row"),
    ("fret-ui-studio", "SwatchButton", "button", "swatch"),
}


def fret_node_header(
    tokens: list[str], groups: dict[int, int], start: int,
) -> tuple[int, int | None, str, str, str]:
    index = start + 1
    handle = part = wire = ""
    if tokens[index:index + 1] == ["&"]:
        handle = tokens[index + 1]
        index += 2
    args = index if tokens[index:index + 1] == ["("] and index in groups else None
    if args is not None:
        index = groups[args] + 1
    while index < len(tokens):
        if tokens[index] == "@":
            if index + 2 in groups and tokens[index + 2] == "(":
                end = groups[index + 2]
                if (tokens[index + 1] == "wire" and end == index + 8
                        and tokens[index + 3:index + 5] == ["headless", "::"] and tokens[index + 6] == "::"):
                    wire = tokens[index + 7]
                index = end + 1
            elif index + 1 < len(tokens) and tokens[index + 1].isidentifier():
                index += 2
            else:
                break
        elif tokens[index] == "state_scope" and index + 1 < len(tokens) and tokens[index + 1].isidentifier():
            index += 2
        elif tokens[index] == "as":
            index += 2 if tokens[index + 1:index + 2] == ["export"] else 1
            if tokens[index:index + 1] != ["part"]:
                break
            part = tokens[index + 1]
            index += 2
            if tokens[index:index + 1] == ["="]:
                index += 2
            if tokens[index:index + 3] == [":", "Skin", "<"]:
                index = rust_decl_end(tokens, groups, index + 3, {">"}) + 1
        else:
            break
    return index, args, handle, part, wire


def fret_scrim_call_end(tokens: list[str], groups: dict[int, int], index: int) -> int | None:
    while index + 1 < len(tokens) and tokens[index].isidentifier() and tokens[index + 1] == "::":
        index += 2
    if tokens[index:index + 2] == ["modal_scrim", "("] and index + 1 in groups:
        return groups[index + 1] + 1
    return None


def studio_scrim_issues(
    tokens: list[str], groups: dict[int, int], node: int, props: dict[str, tuple[int, int]],
    handle: str, part: str, controller: str, scrims: set[str],
) -> Iterator[tuple[int, str]]:
    modal_port = controller in FRET_MODAL_CONTROLLERS or tokens[node] in FRET_MODAL_TAGS
    for prop, (start, end) in props.items():
        if prop not in {"scrim_color", "scrim_blur"} and not (
            prop == "backdrop_blur" and (modal_port or "scrim_color" in props)
        ):
            continue
        value = tokens[start:end]
        field = "color" if prop == "scrim_color" else "blur"
        call_end = fret_scrim_call_end(tokens, groups, start)
        if ((len(value) == 3 and value[0] in scrims and value[1:] == [".", field])
                or (call_end is not None and tokens[call_end:end] == [".", field])):
            continue
        if (modal_port and prop == "scrim_color" and len(value) == 6
                and value[0] == "$" and value[1] in {"AppTokens", "StudioTokens"}
                and value[2:] == [".", "scrim", ".", "modal"]):
            continue  # The headless controller paints its own scrim with a theme color.
        yield start - 2, f"raw {prop}. Reuse modal_scrim or an official modal component"

    names = {"scrim", "modal_scrim"}
    key = tokens[slice(*props["key"])] if "key" in props else []
    bg = tokens[slice(*props["bg"])] if "bg" in props else []
    named_scrim = handle in names or part in names or key in (['"scrim"'], ['"modal_scrim"'])
    if (named_scrim and {"bg", "backdrop_blur"} & props.keys()) or bg[-4:] == [".", "scrim", ".", "modal"]:
        yield node, "raw modal scrim node. Reuse an official modal component"


def fret_has_click(tokens: list[str], groups: dict[int, int], body: int) -> bool:
    if tokens[body:body + 1] != ["{"] or body not in groups:
        return False
    for index in ungrouped_indices(groups, body + 1, groups[body]):
        if tokens[index:index + 2] == ["on", "click"]:
            arrow = groups.get(index + 2, index + 1) + 1
            if tokens[arrow:arrow + 1] == ["=>"]:
                return True
    return False


def fret_shell_anchor(tokens: list[str], props: dict[str, tuple[int, int]], handle: str, part: str) -> str:
    if part or handle:
        return part or handle
    if "key" in props:
        return "".join(tokens[slice(*props["key"])])
    if "a11y_label" in props:
        value = tokens[slice(*props["a11y_label"])]
        return value[2] if value[:2] == ["t", "("] and len(value) > 2 else "".join(value)
    return ""


def fret_component_issues(
    tokens: list[str], groups: dict[int, int], breaks: set[int], body: int,
    registry: str, name: str, controller: str, allowances: set[tuple[str, str, str, str]], root_role: str = "",
) -> Iterator[tuple[int, str]]:
    studio = registry == "fret-ui-studio"
    primitive = name in {"Button", "IconButton"}
    if primitive and not studio:
        return
    node_tags = FRET_SCRIM_TAGS if studio else FRET_SHELL_TAGS

    def walk(
        start: int, end: int, scrims: set[str], root_controller: str, depth: int,
    ) -> Iterator[tuple[int, str]]:
        # Step over expression groups and descend into node/branch bodies. The
        # statement head identifies pure expressions and handler blocks to skip.
        statement = start
        for index in ungrouped_indices(groups, start, end):
            token = tokens[index]
            previous = tokens[index - 1]
            continued_expr = previous in FRET_EXPRESSION_CONTINUATIONS or (
                previous == ">" and tokens[statement] in FRET_NON_NODE_BLOCKS | FRET_CONTROL_FLOW
            )
            if (index == start or previous in {";", "}"} or (
                index in breaks and not continued_expr and token not in {"{", "as", "@", "state_scope"}
            )):
                statement = index
                if studio and token == "let" and tokens[index + 1].isidentifier():
                    binding = tokens[index + 1]
                    scrims.discard(binding)
                    value = rust_decl_end(tokens, groups, index + 2, {"=", ";", "}"}) + 1
                    call_end = fret_scrim_call_end(tokens, groups, value)
                    if call_end is not None and (call_end in breaks or tokens[call_end:call_end + 1] in ([";"], ["}"])):
                        scrims.add(binding)
                if token in node_tags and tokens[index + 1] != "::":
                    child, args, handle, part, wire = fret_node_header(tokens, groups, index)
                    props = {} if args is None else {
                        tokens[left]: (left + 2, right)
                        for left, right in fret_arguments(tokens, groups, args)
                        if tokens[left + 1:left + 2] == [":"]
                    }
                    if not primitive and token in FRET_SHELL_TAGS and (
                        token == "button" or fret_has_click(tokens, groups, child)
                    ):
                        wrapped_root = depth == 0 and controller in FRET_ACTIVATION_CONTROLLERS
                        # The shell check also covers visual faces that receive their wire at
                        # a call site. Only the compiler determines behavioral ownership.
                        projected_part = (
                            wire in FRET_COMPOUND_HEADLESS_PARTS
                            or (depth == 0 and root_role in FRET_COMPOUND_HEADLESS_PARTS)
                            or (bool(controller) and bool(part) and part not in {"root", "option"})
                            or part in {"trigger", "close", "safe_action", "authored_close", "sortable_handle"}
                        )
                        if not wrapped_root and not projected_part:
                            anchor = fret_shell_anchor(tokens, props, handle, part)
                            site = (registry, name, token, anchor)
                            if site in allowances:
                                allowances.remove(site)
                            else:
                                yield index, f"{name} uses raw {token}. Reuse Button, IconButton, or a headless controller"
                    if studio:
                        yield from studio_scrim_issues(tokens, groups, index, props, handle, part, root_controller, scrims)
            if token == "{" and index in groups and tokens[statement] not in FRET_NON_NODE_BLOCKS:
                branch = tokens[statement] in FRET_CONTROL_FLOW or previous == "=>"
                branch_root = tokens[statement] in {"if", "else", "match"} or previous == "=>"
                yield from walk(
                    index + 1,
                    groups[index],
                    scrims.copy(),
                    root_controller if branch else "",
                    depth if branch_root else depth + 1,
                )

    yield from walk(body + 1, groups[body], set(), controller, 0)


def check_official_registry_sources(
    sources: Mapping[Path, str],
    errors: list[str],
    *,
    require_all_allowances: bool | None = None,
) -> None:
    allowances = EXISTING_REGISTRY_SHELLS.copy()
    scanned_registries: set[str] = set()
    for path, source in sorted(sources.items()):
        if path.suffix != ".fret" or not path.is_relative_to(ROOT / "registries"):
            continue
        rel = path.relative_to(ROOT)
        registry = rel.parts[1]
        if registry not in {"fret-ui-app", "fret-ui-studio"} or rel.parts[2:3] != ("src",):
            continue
        scanned_registries.add(registry)
        lexed = list(source_tokens(source, FRET_TOKEN))
        tokens = [token for token, _ in lexed]
        groups = rust_groups(tokens)
        breaks = {i for i in range(1, len(lexed))
                  if "\n" in source[lexed[i - 1][1] + len(tokens[i - 1]):lexed[i][1]]}
        newlines = [match.start() for match in re.finditer("\n", source)]

        def report(index: int, issue: str) -> None:
            line = bisect_right(newlines, lexed[index][1]) + 1
            errors.append(f"{rel.as_posix()}:{line}: {issue}")

        for index in ungrouped_indices(groups, 0, len(tokens)):
            kind = tokens[index]
            if registry == "fret-ui-studio" and tokens[index:index + 2] in (
                ["fn", "modal_scrim"], ["struct", "ModalScrim"],
            ):
                report(index, "duplicate modal_scrim policy. Reuse the shared helper or an official modal component")
            if (kind not in {"component", "skin"} or index + 1 >= len(tokens)
                    or not re.fullmatch(r"[A-Z][A-Za-z0-9]*", tokens[index + 1])):
                continue
            name = tokens[index + 1]
            params = rust_decl_end(tokens, groups, index + 2, {"(", "{", "@"})
            after_params = params
            if tokens[params:params + 1] == ["("] and params in groups:
                for left, right in fret_arguments(tokens, groups, params):
                    if tokens[left] == "inout":
                        left += 2 if tokens[left + 1:left + 2] in (["!"], ["?"]) else 1
                    if (tokens[left:left + 3] == ["high_contrast", ":", "Bool"]
                            and (left + 3 == right or tokens[left + 3] in {"=", "@"})):
                        report(left, f"{name} duplicates high_contrast: Bool. Read the environment or theme contrast token")
                after_params = groups[params] + 1
            if kind == "component":
                body = rust_decl_end(tokens, groups, after_params, {"{"})
                wraps = tokens[after_params:after_params + 4]
                controller = wraps[3] if len(wraps) == 4 and wraps[:3] == ["wraps", "headless", "::"] else ""
                if body in groups:
                    role = tokens[after_params + 5] if controller and tokens[after_params + 4:after_params + 5] == ["::"] else ""
                    for site, issue in fret_component_issues(tokens, groups, breaks, body, registry, name, controller, allowances, role):
                        report(site, issue)

    full_scan = (
        require_all_allowances
        if require_all_allowances is not None
        else {"fret-ui-app", "fret-ui-studio"} <= scanned_registries
    )
    if full_scan:
        for entry in sorted(allowances):
            errors.append(
                f"tools/check_boundaries.py: stale EXISTING_REGISTRY_SHELLS entry {entry!r} "
                "was not matched by any registry source"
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


USER_FACING_JARGON_TEXT = re.compile(
    r"(?:"
    r"\b[Pp]lan\s+\d+\b"
    r"|\b[Ww]ave\s+(?:[A-Z](?:\d+[A-Za-z0-9._-]*|[._-][A-Za-z0-9]+)?(?![a-z])|[a-z]\d+|\d+[A-Za-z0-9._-]*)\b"
    r"|(?<![A-Za-z0-9])compound[-_](?:wave[-_][A-Za-z0-9]+|[sgSG]\d+)(?![A-Za-z0-9])"
    r"|(?<![A-Za-z0-9])(?:wave[-_](?:[a-zA-Z]\d*|\d+)|plan[-_]?\d+)(?![A-Za-z0-9])"
    r"|\b(?:S[12]|G[12])\b"
    r")"
)
USER_FACING_JARGON_TITLE = re.compile(
    USER_FACING_JARGON_TEXT.pattern + r"|(?<![A-Za-z0-9])(?i:[sg][12])(?![A-Za-z0-9])"
)
USER_FACING_JARGON_STORY_ID = re.compile(
    r"(?:"
    r"compound[-_](?:wave[-_][A-Za-z0-9]+|[sg]\d+)"
    r"|(?<![A-Za-z0-9])(?:wave[-_](?:[a-z]\d*|\d+)|plan[-_]?\d+|[sg]\d+)(?![A-Za-z0-9])"
    r")",
    re.IGNORECASE,
)
USER_FACING_JARGON_PATH = re.compile(
    r"(?:"
    r"compound[-_](?:wave[-_][A-Za-z0-9]+|[sg]\d+)"
    r"|(?<![A-Za-z0-9])(?:wave[-_](?:[a-z]\d*|\d+)|plan[-_]?\d+)(?![A-Za-z0-9])"
    r")",
    re.IGNORECASE,
)
USER_FACING_JARGON_STORY_PATH = re.compile(
    r"(?:"
    r"compound[-_](?:wave[-_][A-Za-z0-9]+|[sg]\d+)"
    r"|(?<![A-Za-z0-9])(?:wave[-_](?:[a-z]\d*|\d+)|plan[-_]?\d+|[sg][12])(?![A-Za-z0-9])"
    r")",
    re.IGNORECASE,
)
USER_FACING_JARGON_EXPORT = re.compile(
    r"(?:"
    r"Compound(?:Wave[A-Z0-9][A-Za-z0-9]*|[SG]\d+\b)"
    r"|(?:^|(?<=[a-z_]))(?:Plan\d+|Wave(?:[A-Z]\d*|\d+)|[SG][12])(?=$|[A-Z_])"
    r"|(?<![A-Za-z0-9])(?:wave[-_](?:[a-zA-Z]\d*|\d+)|plan[-_]?\d+|[sgSG][12])(?![A-Za-z0-9])"
    r")"
)
FRET_EXPORT_DECL_KINDS = {"component", "skin", "tokens", "struct", "enum", "theme", "fn"}


def _is_user_facing_fret_path(rel: Path) -> bool:
    if rel.suffix != ".fret":
        return False
    return (
        rel.parts[:1] in {("registries",), ("examples",)}
        or rel.parts[:2] == ("site", "demos")
        or (len(rel.parts) >= 4 and rel.parts[0] == "crates" and rel.parts[2] == "examples")
    )


def _is_internal_registry_compound_barrel(rel: Path) -> bool:
    return (
        len(rel.parts) >= 6
        and rel.parts[0] == "registries"
        and rel.parts[1].startswith("fret-ui-")
        and rel.parts[2:5] == ("src", "components", "compound")
    )


def _fret_string_content(token: str) -> str | None:
    if token.startswith('"') and token.endswith('"') and len(token) >= 2:
        return token[1:-1]
    if token.startswith('f"') and token.endswith('"') and len(token) >= 3:
        return token[2:-1]
    if token.startswith("r") and '"' in token:
        first = token.index('"')
        hashes = token[1:first]
        suffix = '"' + hashes
        if all(ch == "#" for ch in hashes) and token.endswith(suffix) and len(token) > first + len(suffix):
            return token[first + 1:-len(suffix)]
    return None


def _exported_fret_symbols(tokens: list[str], groups: dict[int, int]) -> Iterator[tuple[int, str]]:
    for index in ungrouped_indices(groups, 0, len(tokens)):
        if tokens[index] != "export":
            continue
        cursor = index + 1
        if tokens[cursor:cursor + 1] == ["("] and cursor in groups:
            cursor = groups[cursor] + 1
        if cursor >= len(tokens):
            continue
        kind = tokens[cursor]
        if kind in FRET_EXPORT_DECL_KINDS and cursor + 1 < len(tokens):
            name = tokens[cursor + 1]
            if name.isidentifier():
                yield cursor + 1, name
            continue
        if kind == "import":
            cursor += 1
            if cursor >= len(tokens):
                continue
        if tokens[cursor] == "{" and cursor in groups:
            for left, right in fret_arguments(tokens, groups, cursor):
                item_tokens = tokens[left:right]
                if not item_tokens:
                    continue
                if "as" in item_tokens:
                    as_pos = item_tokens.index("as")
                    if as_pos + 1 < len(item_tokens) and item_tokens[as_pos + 1].isidentifier():
                        yield left + as_pos + 1, item_tokens[as_pos + 1]
                elif item_tokens[0].isidentifier():
                    yield left, item_tokens[0]


def check_user_facing_naming(sources: Mapping[Path, str], errors: list[str]) -> None:
    """Enforce product-domain naming on user-facing Fret files and registry manifests."""
    for path, source in sorted(sources.items()):
        if not path.is_relative_to(ROOT):
            continue
        rel = path.relative_to(ROOT)
        rel_posix = rel.as_posix()

        if rel.parts[:1] == ("registries",) and rel.name == "fret.toml":
            try:
                manifest = tomllib.loads(source)
            except tomllib.TOMLDecodeError:
                continue
            exports = manifest.get("exports")
            if isinstance(exports, dict):
                export_pattern = (
                    USER_FACING_JARGON_STORY_PATH
                    if rel.parts[:2] == ("registries", "stories")
                    else USER_FACING_JARGON_PATH
                )
                for subpath, target in sorted(exports.items()):
                    for candidate in (subpath, target if isinstance(target, str) else ""):
                        if match := export_pattern.search(candidate):
                            errors.append(
                                f"{rel_posix}: internal planning label {match.group(0)!r} in [exports] entry "
                                f"{subpath!r}; use a product-domain name"
                            )
                            break
            continue

        if not _is_user_facing_fret_path(rel):
            continue

        path_pattern = (
            USER_FACING_JARGON_PATH
            if _is_internal_registry_compound_barrel(rel)
            else USER_FACING_JARGON_STORY_PATH
        )
        if match := path_pattern.search(rel_posix):
            errors.append(
                f"{rel_posix}: internal planning label {match.group(0)!r} in filename; "
                "use a product-domain filename"
            )

        for lineno, line in enumerate(source.splitlines(), start=1):
            stripped = line.lstrip()
            if not stripped.startswith("// fret-story "):
                continue
            payload = stripped.removeprefix("// fret-story ").strip()
            try:
                meta = json.loads(payload)
            except json.JSONDecodeError:
                continue
            if isinstance(meta, dict):
                title = meta.get("title")
                if isinstance(title, str) and (match := USER_FACING_JARGON_TITLE.search(title)):
                    errors.append(
                        f"{rel_posix}:{lineno}: internal planning label {match.group(0)!r} in "
                        f"// fret-story title {title!r}; use product-domain copy"
                    )

        lexed = list(source_tokens(source, FRET_TOKEN))
        tokens = [token for token, _ in lexed]
        groups = rust_groups(tokens)
        newlines = [match.start() for match in re.finditer("\n", source)]

        def line_of(token_index: int) -> int:
            return bisect_right(newlines, lexed[token_index][1]) + 1

        story_id_token_indices: set[int] = set()
        for index in range(len(tokens) - 3):
            if tokens[index:index + 3] == ["@", "story", "("]:
                content = _fret_string_content(tokens[index + 3])
                if content is not None:
                    story_id_token_indices.add(index + 3)
                    if match := USER_FACING_JARGON_STORY_ID.search(content):
                        errors.append(
                            f"{rel_posix}:{line_of(index + 3)}: internal planning label {match.group(0)!r} "
                            f"in @story({content!r}); use a product-domain story ID"
                        )

        for index, name in _exported_fret_symbols(tokens, groups):
            if match := USER_FACING_JARGON_EXPORT.search(name):
                errors.append(
                    f"{rel_posix}:{line_of(index)}: internal planning label {match.group(0)!r} "
                    f"in exported symbol {name!r}; use a product-domain export name"
                )

        for index, token in enumerate(tokens):
            if index in story_id_token_indices:
                continue
            content = _fret_string_content(token)
            if content is None:
                continue
            if match := USER_FACING_JARGON_TEXT.search(content):
                errors.append(
                    f"{rel_posix}:{line_of(index)}: internal planning label {match.group(0)!r} "
                    f"in string literal {token}; use product-domain copy or identifiers"
                )


def in_families(name: str, families: set[str]) -> bool:
    name = name.replace("_", "-")
    return any(name == family or name.startswith(f"{family}-") for family in families)


def declared_package_names(dependencies: dict) -> set[str]:
    return {
        spec.get("package", alias) if isinstance(spec, dict) else alias
        for alias, spec in dependencies.items()
    }


def dependency_specs(manifest: dict):
    """Include build, dev and inactive target dependencies, preserving Cargo aliases."""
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
            yield section_label, dep_key, spec


def dependency_requirements(
    manifest: str, workspace: dict, members: Mapping[Path, dict], errors: list[str],
) -> dict[str, dict[str, str]]:
    """Collect original requirement strings before Cargo normalizes them in metadata."""
    requirements: dict[str, dict[str, str]] = {}
    shared = workspace.get("dependencies", {})
    external = declared_package_names({
        alias: spec for alias, spec in shared.items() if isinstance(spec, str) or "path" not in spec
    })

    def record(alias, spec, location, *, member=False):
        if isinstance(spec, str):
            spec = {"version": spec}
        name = spec.get("package", alias)
        if spec.get("workspace") is True or "path" in spec:
            return
        if member and name in external:
            errors.append(f"{location}: {name} must inherit from {manifest} with workspace = true")
        version = spec.get("version")
        if isinstance(version, str):
            requirements.setdefault(name, {}).setdefault(version, location)

    for alias, spec in shared.items():
        record(alias, spec, f"{manifest} [workspace.dependencies]")
    for path, member in members.items():
        for section, alias, spec in dependency_specs(member):
            record(alias, spec, f"{path.as_posix()} [{section}]", member=True)
    return requirements


def segmentation_locks_match() -> bool:
    # Editor text navigation needs the newer UAX tables. The root runtime also
    # supports older 1.x releases, but every checked-in build must agree exactly.
    versions = []
    for lock in ("Cargo.lock", "kits/Cargo.lock", "fuzz/Cargo.lock"):
        with (ROOT / lock).open("rb") as stream:
            packages = tomllib.load(stream)["package"]
        versions.append([p["version"] for p in packages if p["name"] == "unicode-segmentation"])
    return (len(versions[0]) == 1 and versions[0] == versions[1] == versions[2]
            and re.fullmatch(r"1\.(\d+)\.\d+", versions[0][0]) is not None
            and int(versions[0][0].split(".")[1]) >= 14)


def check_dependency_versions(workspaces: list[dict[str, dict[str, str]]], errors: list[str]) -> None:
    for name in sorted(set().union(*workspaces)):
        declarations = [deps[name] for deps in workspaces if name in deps]
        for versions in declarations:
            if len(versions) > 1:
                details = ", ".join(f"{path} = {version!r}" for version, path in versions.items())
                errors.append(f"{name}: inconsistent intra-workspace version requirements: {details}")
        if name == "unicode-segmentation":
            if not segmentation_locks_match():
                errors.append(f"{name}: root, kits and fuzz must lock the same version >=1.14, <2")
            for versions in declarations:
                for version, path in versions.items():
                    if path.startswith("kits/") and version != "1.14":
                        errors.append(f"{name}: {path} must declare the approved 1.14 minimum")
            if declarations == [
                {"1": "Cargo.toml [workspace.dependencies]"},
                {"1.14": "kits/Cargo.toml [workspace.dependencies]"},
            ]:
                continue
        if len(declarations) < 2 or len(set().union(*declarations)) == 1:
            continue
        details = ", ".join(f"{path} = {version!r}" for deps in declarations for version, path in deps.items())
        errors.append(f"{name}: inconsistent cross-workspace version requirements: {details}")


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
    for dep in sorted(dependencies & DOCKSPACE_PACKAGES):
        if not workspace_member and (
            (package_name == "dockspace_chrome" and dep == "dockspace")
            or (package_name == "dockspace_host" and dep in {"dockspace", "dockspace_chrome"})
        ):
            continue
        if dep == "dockspace_host":
            if path != Path("kits/fret-dockspace/Cargo.toml"):
                errors.append(f"{path.as_posix()}: dockspace_host may only be declared by fret-dockspace")
        elif path not in DOCKSPACE_OWNERS:
            errors.append(f"{path.as_posix()}: {dep} may only be declared by fret-host and fret-dockspace")


def check_platform_adapter_dependencies(pkg: dict, errors: list[str]) -> None:
    name = pkg["name"]
    path = Path(pkg["manifest_path"])
    location = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else str(path)
    is_host = name == "fret-host" and path == ROOT / "crates/fret-host/Cargo.toml"
    for dep in pkg["dependencies"]:
        dependency = dep["name"]
        if is_host and dependency in HOST_RAW_OS_DEPS:
            errors.append(f"{location}: raw OS dependency {dependency} belongs in a platform adapter")
        target = PLATFORM_ADAPTER_TARGETS.get(dependency)
        if target and (not is_host or dep.get("kind") is not None or dep.get("target") != target):
            errors.append(
                f"{location}: {dependency} is only allowed as a normal {target} dependency of fret-host"
            )
        if name in PLATFORM_ADAPTER_CRATES and dependency in ALLOWED_EXTERNAL_DEPS[name] and (
            dep.get("target") != PLATFORM_ADAPTER_TARGETS[name] or dep.get("kind") is not None
        ):
            errors.append(f"{location}: {dependency} requires {PLATFORM_ADAPTER_TARGETS[name]}")


def check_patches(path: Path, manifest: dict, errors: list[str]) -> None:
    patches = declared_package_names(manifest.get("patch", {}).get("crates-io", {}))
    for name in sorted(patches & BANNED_PACKAGES):
        errors.append(f"{path.as_posix()}: {name} is forbidden in [patch.crates-io]")


def check_facade(pkg: dict, errors: list[str]) -> None:
    """Check declarations even for inactive targets, aliases and dev dependencies."""
    name = pkg["name"]
    deps = pkg["dependencies"]
    if any(dep["name"] == "fret" for dep in deps):
        errors.append(f"{name}: workspace crates cannot depend on the fret facade")
    if name != "fret":
        return
    expected = {crate.removeprefix("fret-"): [f"dep:{crate}"] for crate in ALLOWED_INTERNAL_DEPS[name]}
    expected.update(default=["core", "render"], source=["data", "fret-data/source"],
                    vello=["wgpu", "fret-wgpu/vello"])
    if pkg["features"] != expected:
        errors.append("fret: keep core/render hostless defaults and one additive feature per crate")
    if ({dep["name"] for dep in deps} != ALLOWED_INTERNAL_DEPS[name]
            or any(not dep["optional"] or dep.get("features") or dep.get("kind") is not None
                   or dep.get("rename") for dep in deps)):
        errors.append("fret: only optional, feature-neutral workspace dependencies are permitted")


def production_attrs(tokens, groups, pos):
    attrs = []
    while tokens[pos:pos + 2] == ["#", "["] and pos + 1 in groups:
        end = groups[pos + 1]
        attrs.append(tokens[pos + 2:end])
        pos = end + 1
    enabled = not any(attr[:2] == ["cfg", "("] and production_cfg(attr[2:-1]) is False
                      for attr in attrs)
    return pos, attrs, enabled


def public_record_fields(tokens, groups, body, macro):
    """Canonical literal signature, empty for opaque and unit structs."""
    fields = []
    pos = body + 1
    while pos < groups[body]:
        pos, _, enabled = production_attrs(tokens, groups, pos)
        end = rust_decl_end(tokens, groups, pos, {",", "}", ")", ";"})
        if end > groups[body]:
            return ""
        if tokens[end] == ";":  # record! appends a private field after the semicolon.
            return ""
        if enabled:
            if tokens[pos] == "pub" and tokens[pos + 1:pos + 3] not in (
                    ["(", "crate"], ["(", "self"], ["(", "super"], ["(", "in"]):
                pos += 1
            elif macro not in {"record", "fields_with_defaults"}:
                return ""
            type_end = rust_decl_end(tokens, groups, pos, {"="}) if macro == "fields_with_defaults" else end
            fields.append(" ".join(tokens[pos:type_end]))
        pos = end + 1
    return ", ".join(fields)


def production_records(source):
    lexed = list(rust_tokens(source))
    tokens = [token for token, _ in lexed]
    groups = rust_groups(tokens)
    records, defaults, excluded = [], set(), []

    def visit(i, end, module=(), macro=None):
        while i < end:
            i, attrs, enabled = production_attrs(tokens, groups, i)
            if i >= end:
                break
            if macro == "fields_with_defaults" and i + 1 in groups:
                if enabled:
                    name = (*module, tokens[i])
                    defaults.add(name)
                    fields = public_record_fields(tokens, groups, i + 1, macro)
                    if fields:
                        records.append((name, fields, attrs, source.count("\n", 0, lexed[i][1]) + 1))
                return
            if macro == "data_records" and tokens[i] == "[":
                attrs.append(["derive", "(", *tokens[i + 1:groups[i]], ")"])
                i = groups[i] + 1
            public = tokens[i] == "pub"
            head = i + public
            if public and tokens[head:head + 2] in (["(", "crate"], ["(", "super"],
                                                     ["(", "self"], ["(", "in"]):
                head = groups[head] + 1
                public = False
            kind = tokens[head] if head < end else ""
            if kind == "mod" and head + 2 < end:
                child = (*module, tokens[head + 1])
                body = head + 2
                if tokens[body] == ";" and not enabled:
                    excluded.append(child)
                if body in groups and enabled:
                    visit(body + 1, groups[body], child)
                i = groups.get(body, body) + 1
            elif kind in {"struct", "impl"} and head + 1 < end:
                stops = {"{", ";"}
                if kind == "struct":
                    stops |= {"(", "where"}
                body = rust_decl_end(tokens, groups, head + 1, stops)
                if tokens[body:body + 1] == ["where"]:
                    body = rust_decl_end(tokens, groups, body + 1, {"{", ";"})
                if enabled and kind == "impl":
                    for j in range(head + 1, body - 2):
                        if tokens[j:j + 2] == ["Default", "for"]:
                            defaults.add((*module, tokens[j + 2]))
                elif enabled and public and body in groups and tokens[head + 1] != "$":
                    fields = public_record_fields(tokens, groups, body, macro)
                    if fields:
                        line = source.count("\n", 0, lexed[i][1]) + 1
                        records.append(((*module, tokens[head + 1]), fields, attrs, line))
                i = groups.get(body, body) + 1
            elif tokens[head + 1:head + 2] == ["!"] and head + 2 in groups:
                body = head + 2
                if enabled:
                    visit(body + 1, groups[body], module, kind)
                i = groups[body] + 1
            elif kind == "macro_rules" and head + 3 in groups:
                i = groups[head + 3] + 1
            else:
                i = groups.get(i, i) + 1

    visit(0, len(tokens))
    return records, defaults, excluded


# Keys identify the source file and complete inline module path. Signatures retain
# every field and type token in declaration order, independent of formatting.
# Only fixed values, identifiers and wire/ABI records belong here.
FIXED_RECORDS = {
    "crates/fret-core/src/tree.rs": {
        "Transform2d": (
            "translate : [ f32 ; 2 ], scale : [ f32 ; 2 ], rotation : f32, skew : [ f32 ; 2 ], "
            "rotate_x : f32, rotate_y : f32, translate_z : f32, perspective : f32, origin : [ f32 ; 2 ]"
        ),
    },
    "crates/fret-canvas/src/gradient.rs": {
        "GradientStop": "id : GradientStopId, offset : f32, color : Color",
    },
    "crates/fret-canvas/src/painter.rs": {
        "CanvasTriangle": "points : [ Point ; 3 ], color : Color",
    },
    "crates/fret-canvas/src/panner.rs": {
        "GridLine": "axis : GridAxis, data : f64, screen : f64, major : bool",
        "GridTick": "axis : GridAxis, data : f64, screen : f64, label : String, major : bool",
    },
    "crates/fret-canvas/src/path.rs": {
        "FlattenedEdge": (
            "points : [ Point ; 2 ], t : [ f32 ; 2 ], arc_length : [ f64 ; 2 ], subpath_index : usize, "
            "segment_index : usize"
        ),
    },
    "crates/fret-canvas/src/path/hit.rs": {
        "PathSample": "point : Point, tangent : Point, normal : Point, t : f32, arc_length : f64",
    },
    "crates/fret-canvas/src/stroke.rs": {
        "StrokeVertex": "position : [ f32 ; 2 ], color : [ f32 ; 4 ]",
    },
    "crates/fret-compiler/src/manifest.rs": {
        "SemVerRange": "min : SemVer, max_excl : SemVer",
    },
    "crates/fret-compiler/src/material.rs": {
        "MaterialAbi": "param_schema_hash : u64, byte_size : u32",
        "MaterialShaderParam": (
            "name : String, ty : MaterialShaderParamType, wire_type : String, nullable : bool, has_default : "
            "bool"
        ),
    },
    "crates/fret-core/src/behaviors/motion/curve.rs": {
        "MotionSample": "position : [ f32 ; 4 ], velocity : [ f32 ; 4 ]",
    },
    "crates/fret-core/src/behaviors/scope.rs": {
        "ScopeId": "u64",
    },
    "crates/fret-core/src/behaviors/selection.rs": {
        "GridCell": "row : usize, column : usize",
    },
    "crates/fret-core/src/input/arena.rs": {
        "ArenaCandidateId": "u32",
        "GestureId": "u64",
        "OwnerStamp": "node : NodeId, occupant : OccupantEpoch, registration_gen : u32",
        "PointerSequenceKey": (
            "device : InputDeviceId, pointer : PointerId, button : PointerButton, sequence : "
            "PhysicalSequenceId"
        ),
    },
    "crates/fret-core/src/input/keymap.rs": {
        "ShortcutStroke": "stroke : KeyStroke, primary : bool",
    },
    "crates/fret-core/src/input/keys.rs": {
        "PhysicalKey": "u16",
    },
    "crates/fret-core/src/input/mod.rs": {
        "ActionId": "u32",
        "CueId": "SmolStr",
        "DragKindId": "u32",
        "InputDeviceId": "u64",
        "KeyStroke": "key : KeyCode, modifiers : Modifiers, physical_key : Option < PhysicalKey >",
        "Modifiers": "shift : bool, ctrl : bool, alt : bool, meta : bool, caps_lock : bool, num_lock : bool",
        "PhysicalSequenceId": "u64",
        "SeatId": "u32",
        "SeatStamp": "seat : SeatId, generation : u64",
        "TransactionId": "u64",
    },
    "crates/fret-core/src/input/pen.rs": {
        "PenDynamics": (
            "pressure : Option < f32 >, tilt_x : Option < f32 >, tilt_y : Option < f32 >, twist : Option < "
            "f32 >, eraser : bool"
        ),
    },
    "crates/fret-core/src/input/world.rs": {
        "Ray3": "origin : [ f32 ; 3 ], dir : [ f32 ; 3 ]",
        "WorldUiHit": "x : f32, y : f32, distance : f32, front_facing : bool",
        "WorldUiPanel": "id : S, quad : WorldUiQuad, cull : Option < WorldUiFace >",
        "WorldUiQuad": (
            "origin : [ f32 ; 3 ], right : [ f32 ; 3 ], down : [ f32 ; 3 ], width_px : f32, height_px : f32, "
            "pixels_per_unit : f32"
        ),
    },
    "crates/fret-core/src/layout.rs": {
        "EdgeInsets": (
            "start : Length, end : Length, top : Length, bottom : Length, left : Option < Length >, right : "
            "Option < Length >"
        ),
    },
    "crates/fret-core/src/layout/geometry.rs": {
        "Edges": "left : T, right : T, top : T, bottom : T",
        "Line": "start : T, end : T",
        "Size": "width : T, height : T",
    },
    "crates/fret-core/src/resource.rs": {
        "AtlasRegion": (
            "uv : UvRect, source_size : [ u32 ; 2 ], trim_offset : [ u32 ; 2 ], visible_size : [ u32 ; 2 ], "
            "rotated : bool, nine_slice : Option < NineSliceInsets >"
        ),
    },
    "crates/fret-core/src/runtime/layout_kernel.rs": {
        "CellPlacement": (
            "row : u16, column : u16, left : Option < Length >, right : Option < Length >, top : Option < "
            "Length >"
        ),
    },
    "crates/fret-core/src/runtime/str_scratch.rs": {
        "StrRef": "offset : u32, len : u32",
    },
    "crates/fret-core/src/runtime/theme_and_text.rs": {
        "InkSlotId": "u32",
        "TextMetrics": (
            "font_family : MetricField < u32 >, font_size : MetricField < Length >, font_weight : MetricField "
            "< f32 >, line_height : MetricField < f32 >, text_align : MetricField < Alignment >, font_style : "
            "MetricField < FontStyle >, font_numeric : MetricField < bool >, letter_spacing : MetricField < "
            "Length >, lang : MetricField < Option < u16 > >, overflow_wrap : MetricField < OverflowWrap >"
        ),
        "ThemeContextId": "u16",
        "ThemeScopeId": "u16",
        "TokenSchemaId": "u8",
        "TokenSlotId": "u16",
    },
    "crates/fret-core/src/semantics.rs": {
        "SourceSpan": "file_id : u32, start : usize, len : usize",
    },
    "crates/fret-core/src/state.rs": {
        "FrameClockSample": "frame_epoch : u64, dt_seconds : f32, monotonic_ns : u64",
    },
    "crates/fret-core/src/text/geometry.rs": {
        "Caret": "byte : usize, affinity : Affinity",
    },
    "crates/fret-core/src/text/ime.rs": {
        "Utf16Range": "start : usize, end : usize",
    },
    "crates/fret-core/src/text/mod.rs": {
        "DocRevision": "u64",
    },
    "crates/fret-core/src/text/settlement.rs": {
        "TextEditSeq": "u64",
    },
    "crates/fret-core/src/value.rs": {
        "PathId": "u32",
    },
    "crates/fret-data/src/atlas.rs": {
        "AtlasRect": "x : u32, y : u32, width : u32, height : u32",
    },
    "crates/fret-data/src/patch/mod.rs": {
        "PublishBatchId": "u64",
    },
    "crates/fret-data/src/reflect.rs": {
        "KeyframeAddress": "u64",
    },
    "crates/fret-data/src/schema.rs": {
        "PartId": "& ' static str",
    },
    "crates/fret-data/src/value.rs": {
        "MountId": "SmolStr",
    },
    "crates/fret-devtools/src/workbench/literals.rs": {
        "ByteRange": "start : usize, end : usize",
    },
    "crates/fret-driver/src/driver_core/mod.rs": {
        "DriverClockSample": "real : Instant, sim_delta : Duration",
    },
    "crates/fret-driver/src/lib.rs": {
        "HostWindowId": "u64",
        "SurfaceId": "u64",
    },
    "crates/fret-inspector/src/asset.rs": {
        "AssetId": "u64",
    },
    "crates/fret-inspector/src/collections.rs": {
        "DraftId": "u64",
    },
    "crates/fret-inspector/src/transaction.rs": {
        "DocumentId": "u64",
        "TargetId": "u64",
        "TargetRef": "document : DocumentId, target : TargetId",
    },
    "crates/fret-inspector/src/view.rs": {
        "GroupId": "SmolStr",
        "ReasonId": "SmolStr",
        "SchemaId": "SmolStr",
    },
    "crates/fret-loader/src/container.rs": {
        "AbiContract": (
            "abi_major : u16, min_reader_minor : u16, required_features : u64, semantic_epoch : u32"
        ),
        "FretbHeader": (
            "role : BundleRole, signature_verified : bool, uses_hdr_color : bool, section_count : u16, "
            "total_byte_len : u32, binding_hash : [ u8 ; 1 6 ], presentation_hash : [ u8 ; 1 6 ], "
            "abi_contract : AbiContract, content_blake3_128 : [ u8 ; 1 6 ]"
        ),
        "SectionEntry": "kind : SectionKind, version : u16, elem_count : u32, byte_offset : u32, byte_len : u32",
    },
    "crates/fret-loader/src/host_bus.rs": {
        "HostBusHeader": (
            "extern_count : u32, action_count : u32, control_wrap_count : u32, material_count : u32, "
            "entry_port_count : u32"
        ),
        "MaterialParamLayout": "material_name_hash : u64, param_schema_hash : u64, byte_size : u32, flags : u32",
    },
    "crates/fret-loader/src/ink_and_text.rs": {
        "InkSlotId": "u32",
    },
    "crates/fret-loader/src/rom_abi.rs": {
        "RomMotionTiming": "duration_ms : f32, delay_ms : f32, iterations : f32, flags : u16",
        "RomOwnerHeader": "id : u16, name : u32, binding_count : usize",
        "RomTreeRecord": (
            "tag : RomRecordTag, end : usize, symbol : u32, handle : u32, flags : u16, refs : & ' a [ [ u8 ; "
            "4 ] ], payload : & ' a [ [ u8 ; 4 ] ]"
        ),
    },
    "crates/fret-loader/src/type_table.rs": {
        "ImportedTokenSlotDesc": (
            "slot_path_hash : u64, type_abi_hash : u64, local_slot : u16, expected_type_tag : u8, flags : u8, "
            "local_type_id : u16, reserved : u16"
        ),
        "NominalTypeHeader": "kind : NominalTypeKind, child_offset : u32, child_count : u16",
    },
    "crates/fret-render/src/color_matrix.rs": {
        "ColorMatrix": "rows : [ [ f32 ; 5 ] ; 4 ]",
    },
    "crates/fret-render/src/homography.rs": {
        "Homography2d": "[ [ f32 ; 3 ] ; 3 ]",
    },
    "crates/fret-render/src/paint_payload.rs": {
        "GpuBgImagePayload": (
            "asset_id : u32, modes_packed : u32, reserved : [ u32 ; 2 ], tint_rgba : [ f32 ; 4 ], "
            "slice_insets : [ f32 ; 4 ]"
        ),
        "GpuGradientPayload": (
            "header_packed : u32, angle_or_from_rad : f32, center_x : f32, center_y : f32, stop_colors : [ [ "
            "f32 ; 4 ] ; MAX_GRADIENT_STOPS ], stop_positions : [ f32 ; MAX_GRADIENT_STOPS ]"
        ),
        "PaintTemplateId": "u32",
        "PaintThemeContextId": "u16",
    },
    "crates/fret-render/src/raster/image.rs": {
        "RasterPlacement": "left : i32, top : i32, width : u32, height : u32",
    },
    "crates/fret-render/src/types.rs": {
        "BorderColors": "left : Color, right : Color, top : Color, bottom : Color",
        "BorderWidths": "[ f32 ; 4 ]",
        "Color": "r : f32, g : f32, b : f32, a : f32",
        "Corners": "top_left : f32, top_right : f32, bottom_right : f32, bottom_left : f32",
        "GlyphKey": "font_id : u32, glyph_id : u16, size_px_q4 : u16",
        "GlyphModulation": "color_scale : [ f32 ; 4 ]",
        "MaterialId": "u32",
        "NineSliceInsets": "left : f32, right : f32, top : f32, bottom : f32, inset_scale : f32",
        "PositionedGlyph": "key : GlyphKey, x : f32, y : f32",
        "Rect": "x : f32, y : f32, width : f32, height : f32",
        "TextureId": "u32",
        "UvRect": "u0 : f32, v0 : f32, u1 : f32, v1 : f32",
    },
    "crates/fret-render/src/visual.rs": {
        "GradientStop": "color : Color, offset : f32",
    },
    "crates/fret-syntax/src/source.rs": {
        "Position": "line : u32, column : u32",
    },
    "crates/fret-syntax/src/span.rs": {
        "TextRange": "start : u32, end : u32",
    },
    "crates/fret-wgpu/src/vello_layer.rs": {
        "VelloLayerId": "u32",
    },
    "kits/fret-datetime/src/calendar.rs": {
        "CalendarPeriod": "date : Date, row : usize, column : usize, is_focused : bool, is_disabled : bool",
    },
    "kits/fret-game/src/particles/projection.rs": {
        "ParticleGpuInstance": "pos_size : [ f32 ; 4 ], rot_shape : [ f32 ; 4 ], color : [ f32 ; 4 ], uv_rect : [ f32 ; 4 ]",
    },
    "kits/fret-game/src/particles/spawn.rs": {
        "RangeF32": "min : f32, max : f32",
    },
    "kits/fret-game/src/skill_graph.rs": {
        "SkillNodeId": "u64",
    },
    "kits/fret-grid/src/lib.rs": {
        "GridRect": "x : f64, y : f64, width : f64, height : f64",
    },
    "kits/fret-table/src/lib.rs": {
        "CellKey": "row : RowKey, column : ColumnKey",
    },
    "kits/fret-timeline/src/model.rs": {
        "TrackId": "u64",
    },
    "kits/fret-timeline/src/transport.rs": {
        "LoopRegion": "start : f64, end : f64, enabled : bool",
        "MarkerId": "u64",
    },
    "kits/fret-tooling/src/semantic.rs": {
        "Span": "bytes : ByteSpan, start : Position, end : Position",
    },
    "kits/fret-tooling/src/source.rs": {
        "ByteSpan": "start : usize, end : usize",
        "Position": "line : usize, character : usize",
    },
}

# Existing public literals are evolution debt. Migrate callers before removing
# an entry. New public structs must satisfy the stability rule directly.
EXISTING_LITERAL_SEAMS = {
    "crates/fret-base/src/controls/collection/mod.rs": {
        "CollectionItem": "key : Key, label : SmolStr, disabled : bool",
        "CommandMatch": (
            "action : ActionId, label : SmolStr, availability : CommandAvailability, shortcut : Option < "
            "SmolStr >, matched : FuzzyMatch"
        ),
    },
    "crates/fret-base/src/controls/tree_view/mod.rs": {
        "IndentGuideSpan": "ancestor : TextRowKey, depth : usize, span : Range < f32 >",
        "IndentGuides": "spans : SmallVec < [ IndentGuideSpan ; 4 ] >",
        "StickyParent": "key : TextRowKey, label : SmolStr, depth : usize, offset : f64",
        "TreeRow": "key : Key, label : SmolStr, parent : Option < Key >, expanded : bool, disabled : bool",
    },
    "crates/fret-base/src/projector.rs": {
        "Projection": (
            "pseudo : PseudoState, state : Option < & ' static str >, active : bool, scrubbing : bool, "
            "semantics : ControlSemantics, attrs : SmallVec < [ ( & ' static str , SmolStr ) ; 4 ] >"
        ),
    },
    "crates/fret-base/src/registry.rs": {
        "PartBinding": "owner : PartOwner, node : NodeId",
        "PartOwner": "control : ControlId, part : PartId",
    },
    "crates/fret-base/src/spec.rs": {
        "ControlPartSpec": (
            "name : & ' static str, cardinality : PartCardinality, placement : PartPlacement, required_when : "
            "Option < & ' static str >, role : PartRole, routes : & ' static [ & ' static str ]"
        ),
    },
    "crates/fret-base/src/step.rs": {
        "EditOrigin": "target : NodeId, surface : NodeId, seat : SeatId, source : ChangeSource",
        "StepOutput": "changes : Changes, effects : SmallVec < [ EffectOp ; 2 ] >, proposal : Option < EditProposal >",
    },
    "crates/fret-base/src/write.rs": {
        "WriteRejection": "code : SmolStr, message : SmolStr",
    },
    "crates/fret-canvas/src/lib.rs": {
        "EditTransaction": "before : Snapshot, after : Snapshot",
    },
    "crates/fret-canvas/src/painter/commands.rs": {
        "Stroke": "width : f32, color : Color",
    },
    "crates/fret-canvas/src/panner/grid.rs": {
        "ViewGrid": "minor_step : f64, major_step : f64, ticks : Vec < GridTick >",
    },
    "crates/fret-canvas/src/path/hit.rs": {
        "PathHit": (
            "point : Point, distance : f32, t : f32, arc_length : f64, subpath_index : usize, segment_index : "
            "usize"
        ),
    },
    "crates/fret-canvas/src/stroke.rs": {
        "StrokeBatch": "indices : Range < u32 >, bounds : Rect",
        "StrokeDash": "dash_len : f32, gap_len : f32, phase : f32",
        "StrokeOptions": (
            "width : f32, paint : StrokePaint < ' ramp >, line_cap : StrokeLineCap, line_join : "
            "StrokeLineJoin, miter_limit : f32, dash : Option < StrokeDash >"
        ),
    },
    "crates/fret-compiler/src/component_contracts.rs": {
        "ComponentContract": (
            "slots : BTreeSet < SlotContract >, parts : BTreeMap < String , u16 >, root_capability_mask : "
            "Option < u16 >"
        ),
        "SlotContract": (
            "name : String, fields : Vec < SlotField >, required : bool, has_fallback : bool, cardinality : "
            "SlotCardinality, anchored : bool, repeatable : bool, part : Option < String >, parts : BTreeSet "
            "< String >, capability_mask : u16"
        ),
        "SlotField": "name : String, ty : String",
    },
    "crates/fret-compiler/src/diagnostics.rs": {
        "LintRuleSpec": "name : & ' static str, group : LintGroup, default_level : LintLevel, summary : & ' static str",
        "LintSetting": "level : LintLevel, priority : i32",
    },
    "crates/fret-compiler/src/fmt.rs": {
        "FormatOptions": "line_width : usize, indent_width : usize",
        "TextEdit": "start : u32, end : u32, replacement : String",
    },
    "crates/fret-compiler/src/lib.rs": {
        "EmitSource": "dag : u32, path : String, span : ( u32 , u32 )",
        "HostType": (
            "kind : fret_loader :: NominalTypeKind, name : String, members : Vec < ( String , Option < u16 > "
            ") >"
        ),
        "HostTypes": (
            "nominal : std :: collections :: BTreeMap < u16 , HostType >, actions : std :: collections :: "
            "BTreeMap < String , u16 >"
        ),
        "PackageResolution": (
            "manifests : std :: collections :: BTreeMap < String , PackageManifest >, dependencies : std :: "
            "collections :: BTreeMap < String , std :: collections :: BTreeMap < String , String > >"
        ),
        "ProjectedSource": "path : String, span : ( u32 , u32 )",
        "RowTemplateEntry": "path : String, reference : String, rom_entry : String",
        "SourceModuleLink": (
            "package : String, package_root : String, imports : std :: collections :: BTreeMap < String , "
            "String >"
        ),
    },
    "crates/fret-compiler/src/manifest.rs": {
        "ControlsSpec": "catalog : String",
        "CursorAssetSpec": "file : String, hotspot : [ u32 ; 2 ]",
        "DependencySpec": "version : Option < String >, path : Option < String >, workspace : bool",
        "I18nSpec": "canonical : String, locales : Vec < String >",
        "ManifestUsageReport": (
            "used_dependencies : BTreeSet < String >, used_font_families : BTreeSet < String >, "
            "used_asset_globs : BTreeSet < String >, used_i18n_keys : BTreeSet < String >, declared_i18n_keys "
            ": BTreeSet < String >"
        ),
        "ModTargetSpec": "target : String, target_version : SemVerRange",
        "PackageManifest": (
            "name : String, version : SemVer, role : PackageRole, fret_req : Option < String >, entry : "
            "Option < String >, mod_target : Option < ModTargetSpec >, dependencies : BTreeMap < String , "
            "DependencySpec >, exports : BTreeMap < String , String >, font_families : BTreeMap < String , "
            "FontFamilySpec >, font_lang_overrides : BTreeMap < String , Vec < String > >, asset_includes : "
            "Vec < String >, cursors : BTreeMap < String , CursorAssetSpec >, i18n : Option < I18nSpec >, "
            "controls : Option < ControlsSpec >, lints : ResolvedLintConfig"
        ),
        "WorkspaceManifest": (
            "members : Vec < String >, dependencies : BTreeMap < String , DependencySpec >, lints : "
            "ResolvedLintConfig"
        ),
    },
    "crates/fret-compiler/src/material.rs": {
        "MaterialShaderRef": (
            "name : String, param_schema_hash : u64, byte_size : u32, params : Vec < MaterialShaderParam >, "
            "sites : BTreeSet < MaterialShaderSite >"
        ),
        "MaterialShaderSite": "path : String, span : ( u32 , u32 )",
    },
    "crates/fret-core/src/behaviors/focus.rs": {
        "FocusRecovery": "target : Option < NodeId >",
        "FocusScope": (
            "trap : bool, remember_last : bool, tab_order : Vec < NodeId >, last_focused : Option < NodeId >, "
            "return_focus : Option < NodeId >, trap_pointer : bool, roving : bool"
        ),
        "FocusStep": "direction : FocusDirection, wrap : bool",
        "LogicalFocusRow": "key : SmolStr, index : usize, parent : Option < SmolStr >",
        "NavNeighbors": (
            "up : NavTarget, down : NavTarget, left : NavTarget, right : NavTarget, up_left : NavTarget, "
            "up_right : NavTarget, down_left : NavTarget, down_right : NavTarget"
        ),
    },
    "crates/fret-core/src/behaviors/layers/opening.rs": {
        "FloatingSpec": (
            "target : PlacementTarget, policy : PlacementPolicy, measurement : MeasurementPolicy, "
            "reference_visibility : Option < ReferenceVisibilityPolicy >"
        ),
        "OpenPresentation": (
            "layer : Layer, destination : PresentationDestination, source : PresentationSource < ' a >, "
            "floating : Option < FloatingSpec >, parent_opening : Option < OpeningId >, seat : Option < "
            "PresentationSeat >"
        ),
        "PresentationUpdate": (
            "layer : Option < Layer >, floating : Option < Option < FloatingSpec > >, placement : Option < "
            "Option < Placement > >, placement_target : Option < Option < PlacementTarget > >, placement_size "
            ": Option < PlacementSize >, hide_when_detached : Option < bool >, occlude : Option < bool >, "
            "safe_corridor : Option < bool >, toggle_opener : Option < bool >, scrim_color : Option < Color "
            ">, backdrop_blur : Option < f32 >, scrim_opacity : Option < f32 >, dismiss_on_escape : Option < "
            "bool >, dismiss_on_backdrop : Option < bool >, dismiss_on_blur : Option < bool >, outside_press "
            ": Option < OutsidePressPolicy >, dismiss_on_wheel : Option < bool >, dismiss_on_focus_outside : "
            "Option < bool >, managed_dismissal : Option < bool >, dismiss_open_target : Option < Option < "
            "NodeId > >, click_through_dismiss : Option < bool >, initial_focus : Option < Option < NodeId > "
            ">, auto_focus : Option < bool >, initial_focus_or_root : Option < bool >, "
            "prefer_anchor_focus_on_close : Option < bool >, block_shortcuts : Option < bool >, hide_on_close "
            ": Option < bool >"
        ),
    },
    "crates/fret-core/src/behaviors/layers/portal.rs": {
        "PortalSpec": (
            "host : PortalHost, seat : PresentationSeat, anchor : Option < OccupantId >, floating : Option < "
            "FloatingSpec >, kind : Option < LayerKind >, initial_focus : Option < NodeId >, "
            "dismiss_on_escape : Option < bool >, dismiss_on_backdrop : Option < bool >, dismiss_on_blur : "
            "Option < bool >, dismiss_on_wheel : Option < bool >, command : Option < Arc < CommandContext > >"
        ),
    },
    "crates/fret-core/src/behaviors/motion/easing.rs": {
        "TransitionSpec": "duration : f32, curve : Curve",
    },
    "crates/fret-core/src/behaviors/motion/timeline.rs": {
        "Animation": (
            "duration : f32, delay : f32, curve : Curve, fill : AnimationFill, iterations : "
            "AnimationIterations, direction : AnimationDirection, essential : bool, tracks : Vec < "
            "KeyframeTrack >, markers : Vec < AnimationMarker >"
        ),
    },
    "crates/fret-core/src/behaviors/motion/flip.rs": {
        "FlipState": "bounds : Rect, velocity : [ f32 ; 4 ]",
    },
    "crates/fret-core/src/behaviors/motion/marker.rs": {
        "AnimationMarker": "offset : f32, event : MarkerEvent",
    },
    "crates/fret-core/src/behaviors/motion/spring.rs": {
        "SpringState": "pos : f32, vel : f32, target : f32",
    },
    "crates/fret-core/src/behaviors/placement/geometry.rs": {
        "GeometryInput": (
            "surface : NodeId, target : PlacementTarget, placement : AnchorPlacement, rtl : bool, viewport : "
            "Rect, surface_viewport : Option < Rect >, reference : Option < Rect >, visible_reference : "
            "Option < Rect >, reference_clip : Option < Rect >, reference_layout_width : Option < f32 >, "
            "natural_local : [ f32 ; 2 ], local_origin : [ f32 ; 2 ], local_to_collision : Option < "
            "Homography2d >, collision_to_surface : Option < Homography2d >"
        ),
        "PlacementOutcome": "status : PlacementStatus",
        "PlacementVisibility": "reference_hidden : bool, escaped : bool",
    },
    "crates/fret-core/src/behaviors/placement/mod.rs": {
        "Placement": (
            "side : PlacementSide, align : PlacementAlign, gap : f32, margin : f32, adjustments : "
            "PlacementAdjustments"
        ),
        "PlacementConstraints": "max : [ Option < f32 > ; 2 ], width : Option < f32 >",
    },
    "crates/fret-core/src/behaviors/selection.rs": {
        "SeatSelectionCursor": "anchor : Option < K >, range_head : Option < K >",
        "SelectionDelta": "added : Vec < K >, removed : Vec < K >",
    },
    "crates/fret-core/src/behaviors/tooltip.rs": {
        "Tooltip": "content : NodeId, dwell_seconds : f32, jitter : f32, placement : Placement, interactive : bool",
    },
    "crates/fret-core/src/diagnostics.rs": {
        "WakeSource": "kind : WakeSourceKind, node : Option < NodeId >",
    },
    "crates/fret-core/src/input/arena.rs": {
        "GestureEvent": (
            "gesture : GestureId, candidate : ArenaCandidateId, owner : OwnerStamp, spec : GestureSpec, "
            "delivery : GestureDelivery"
        ),
        "GestureRegistration": "owner : OwnerStamp, spec : GestureSpec, depth : usize, immediate : bool, strict_tap : bool",
        "TransferDragHandoff": (
            "device : InputDeviceId, pointer : PointerId, button : PointerButton, sequence : "
            "PhysicalSequenceId, seat : SeatId, source : OccupantId, kind : DragKindId, effect : DragEffect"
        ),
        "TransferDragIdentity": "key : PointerSequenceKey, seat : SeatId, source : OccupantId",
    },
    "crates/fret-core/src/input/capture.rs": {
        "CaptureRule": "events : CaptureIntercept, action : Option < ActionId >, stop : bool",
    },
    "crates/fret-core/src/input/commands/context.rs": {
        "ContextDomain": "SmolStr",
        "ContextKey": "SmolStr",
    },
    "crates/fret-core/src/input/drag.rs": {
        "ActiveTransferDrag": (
            "key : PointerSequenceKey, gesture_id : GestureId, surface : NodeId, over : Option < ( NodeId , "
            "DropZone ) >, session : & ' a DragSession"
        ),
        "DragPreview": "content : DragPreviewContent, offset : [ f32 ; 2 ]",
        "SpringLoadEvent": (
            "drag_id : TransferDragIdentity, surface : NodeId, target : OccupantId, opening_generation : "
            "Option < u64 >"
        ),
    },
    "crates/fret-core/src/input/edits.rs": {
        "AuthoredEventInput": (
            "source_kind : ChangeSource, seat : SeatId, surface : SurfaceOrigin, tx : TransactionId, point : "
            "Option < [ f32 ; 2 ] >, command_context : Option < Arc < CommandContext > >, payload : Option < "
            "crate :: UiValue >"
        ),
        "AuthoredInputRoute": (
            "surface_generation : Arc < AtomicU64 >, origin_seat : bool, roles : SmallVec < [ Arc < "
            "InputRoleBinding > ; 2 ] >"
        ),
        "EditReceiptDependency": "occupant : OccupantId, tx : TransactionId",
    },
    "crates/fret-core/src/input/keymap.rs": {
        "KeyBinding": (
            "chord : KeyChord, context : Option < ContextTag >, when : Option < WhenExprId >, action : "
            "ActionId, args : Option < UiValue >, layer : i32, allow_in_text_input : bool, repeat : bool, "
            "route : KeyRoutePolicy"
        ),
        "PendingKeyChord": (
            "surface : NodeId, seat : SeatId, domain : Option < & ' a ContextDomain >, strokes : & ' a [ "
            "KeyStroke ], fallback_action : Option < ActionId >, remaining_seconds : f32"
        ),
    },
    "crates/fret-core/src/input/mod.rs": {
        "ContextTag": "SmolStr",
        "CueSpec": "cue : CueId, haptic : HapticKind, param : Option < f32 >",
        "DragPayload": "kind : DragKindId, handles : DragHandles, effect : DragEffect, text : Option < SmolStr >",
        "DropDestination": "surface : SurfaceOrigin, target : NodeId, target_identity : u64, zone : DropZone",
        "DropTarget": "accepts : SmallVec < [ DragKindId ; 2 ] >, zones : DropZones, allow_ui_descendant : bool",
        "InputContext": (
            "surface : NodeId, seat : SeatId, device : InputDeviceId, hit_filter : Option < & ' a HitFilter < "
            "' a > >"
        ),
        "InputSample": "event : InputEvent, origin : InputOrigin",
        "PointerCapture": (
            "id : PointerId, button : PointerButton, target : NodeId, pointer_lock : bool, cancel_on_escape : "
            "bool"
        ),
        "ScrollSample": (
            "source : ScrollSourceId, phase : ScrollPhase, delta : [ f32 ; 2 ], point : [ f32 ; 2 ], time_ns "
            ": u64"
        ),
        "ScrollSourceId": "device : InputDeviceId, pointer : PointerId, sequence : PhysicalSequenceId",
        "SurfaceOrigin": "tree : TreeId, root : NodeId",
        "UiCue": (
            "source : NodeId, trigger : CueTrigger, cue : CueId, haptic : HapticKind, source_kind : "
            "ChangeSource, seat : SeatId, screen_pos : [ f32 ; 2 ], param : Option < f32 >, subframe_offset_s "
            ": f32"
        ),
        "ValueEdit": "mode : EditMode, phase : EditPhase, trigger : CommitPolicy, source_kind : ChangeSource",
        "WriteBinding": "path : PathId, commit : CommitPolicy",
    },
    "crates/fret-core/src/input/pen.rs": {
        "PenInput": "id : u64, phase : PenPhase, sample : PenSample, coalesced : Arc < [ PenSample ] >",
        "PenSample": "point : [ f32 ; 2 ], time_ns : u64, dynamics : PenDynamics",
    },
    "crates/fret-core/src/input/submenu.rs": {
        "FloatingHoverRest": (
            "opening : OpeningId, surface : NodeId, contact : ( InputDeviceId , PointerId ), hit : Option < "
            "NodeId >, underlay : Option < NodeId >"
        ),
    },
    "crates/fret-core/src/input/trace.rs": {
        "RoutingTraceEntry": (
            "event : RoutingEvent, surface : NodeId, seat : SeatId, hit_target : Option < NodeId >, hit_path "
            ": Vec < NodeId >, skipped_hits : Vec < SkippedHit >, gesture_owner : Option < NodeId >, "
            "scroll_candidates : Vec < ScrollCandidate >, final_target : Option < NodeId >, outcome : "
            "RoutingOutcome, blocked_by : Option < NodeId >, reason : RoutingReason"
        ),
        "ScrollCandidate": (
            "hit : NodeId, scroll_target : NodeId, scroll_limit : [ f32 ; 2 ], overscroll_behavior : "
            "OverscrollBehavior, axes : [ Option < ScrollDecision > ; 2 ]"
        ),
        "SkippedHit": "node : NodeId, reason : RoutingReason",
    },
    "crates/fret-core/src/layout.rs": {
        "ArrowLayout": "offset : f32, edge : PlacementSide",
        "BoxModel": "margin : Rect, border : Rect, padding : Rect, content : Rect",
        "ViewportMetrics": "size : [ f32 ; 2 ], safe_area : Edges < f32 >, root_font_size : f32",
    },
    "crates/fret-core/src/layout/grid.rs": {
        "TrackSize": "min : GridMin, max : GridMax",
    },
    "crates/fret-core/src/layout/overlay.rs": {
        "AnchorPlacementSpec": (
            "target : NodeId, placement : AnchorPlacement, offset : [ f32 ; 2 ], flip : bool, "
            "clamp_to_viewport : bool"
        ),
    },
    "crates/fret-core/src/layout/query.rs": {
        "ContainerBreakpoint": "predicate : ContainerPredicate, and : Option < ContainerPredicate >",
        "ContainerPredicate": "axis : LayoutAxis, comparison : ContainerComparison, threshold : f32",
        "ContainerQueryRule": "breakpoint : u8, target : NodeId, priority : u32, layout : ContainerQueryLayout",
        "ContainerQueryScope": "breakpoints : Vec < ContainerBreakpoint >, rules : Vec < ContainerQueryRule >",
    },
    "crates/fret-core/src/observe.rs": {
        "SnapshotNode": (
            "id : NodeId, parent : Option < NodeId >, key : Option < SmolStr >, bounds : Rect, state : "
            "PseudoState, semantics : SemanticsNode"
        ),
    },
    "crates/fret-core/src/resource.rs": {
        "TextureResource": (
            "resolution : Option < TextureResolution >, fallback_texture : Option < TextureId >, "
            "fallback_color : Option < Color >"
        ),
    },
    "crates/fret-core/src/runtime/layout_kernel.rs": {
        "AspectRatioSizing": (
            "ratio : Option < f32 >, external_axis : LayoutAxis, pending_flex_main_fraction : bool, "
            "preferred_external : Option < f32 >, min_external : f32, max_external : f32, "
            "padding_border_external : f32, padding_border_auto : f32"
        ),
        "CompactAxisSizing": "u32",
        "ModBlurBreach": "radius_dp : f32, limit_dp : f32",
        "ModRuntimeDiagnostic": "code : & ' static str, usage : ModRuntimeUsage, limits : ModRuntimeUsage",
    },
    "crates/fret-core/src/runtime/theme_and_text.rs": {
        "NodeTypographySlots": "metrics_id : u32, color_ink : InkSlotId",
        "TextOutline": "width : f32, color : InkSlotId",
        "TextShadow": "offset : [ f32 ; 2 ], blur : f32, color : InkSlotId",
        "ThemeScopeEntry": (
            "ctx : ThemeContextId, parent : Option < ThemeScopeId >, overridden_schemas : [ u64 ; 4 ], "
            "theme_baseline : NodeTypographySlots, paint_dynamic_subs : Option < NonZeroU32 >"
        ),
    },
    "crates/fret-core/src/semantics.rs": {
        "ControlSemantics": (
            "role : SemanticsRole, actions : SemanticsActions, owned : PseudoState, state : PseudoState, "
            "numeric : Option < SemanticsNumeric >, orientation : Option < Orientation >, pressed : Option < "
            "bool >, controls : Vec < NodeId >, active_descendant : Option < NodeId >, has_popup : Option < "
            "HasPopup >, level : Option < usize >, position_in_set : Option < usize >, size_of_set : Option < "
            "usize >, labelled_by : Option < NodeId >, described_by : Option < NodeId >, additional_labels : "
            "SmallVec < [ NodeId ; 4 ] >, additional_descriptions : SmallVec < [ NodeId ; 4 ] >, label : "
            "Option < SmolStr >, description : Option < SmolStr >, live : Option < LiveRegion >, live_off : "
            "bool, multiselectable : bool, aria_disabled : bool, focus_when_disabled : bool, inert : bool, "
            "properties : Option < Arc < SemanticsProperties > >"
        ),
        "SemanticActionRequest": "target : NodeId, action : SemanticsActions, semantics_id : u64, numeric : Option < f64 >",
        "SemanticsNumeric": "value : f64, min : f64, max : f64, step : f64",
    },
    "crates/fret-core/src/semantics/announcements.rs": {
        "LiveAnnouncement": "text : SmolStr, priority : LiveRegion",
    },
    "crates/fret-core/src/state.rs": {
        "OccupantId": "tree : TreeId, node : NodeId, epoch : OccupantEpoch",
        "PseudoChange": "state : PseudoState, origin : ( ChangeSource , SeatId )",
        "SurfaceWakeDemand": "surface_root : NodeId, demand : WakeDemand",
    },
    "crates/fret-core/src/text/cache.rs": {
        "FullTextMetrics": "size : [ f32 ; 2 ], lines : usize, max_lines : Option < usize >, overflow : TextOverflow",
    },
    "crates/fret-core/src/text/effect.rs": {
        "TextModifierRange": "start : f32, end : f32, falloff : f32, progress : f32, unit : TextModifierUnit",
    },
    "crates/fret-core/src/text/ime.rs": {
        "ImeQuery": (
            "node : NodeId, purpose : ImePurpose, cursor_area : Rect, clipped : bool, marked_range_utf16 : "
            "Option < Utf16Range >"
        ),
    },
    "crates/fret-core/src/text/mod.rs": {
        "RichText": "text : SmolStr, spans : Vec < TextSpan >, inline_boxes : Vec < InlineBox >",
        "TextSpan": (
            "range : Range < usize >, color : Option < Color >, weight : Option < FontWeight >, size : Option "
            "< f32 >, letter_spacing : Option < f32 >, underline : bool, strikethrough : bool, overline : "
            "bool, decoration_color : Option < Color >, font_family : Option < SmolStr >, lang : Option < "
            "SmolStr >, font_style : Option < FontStyle >, background_color : Option < Color >, link_id : "
            "Option < SmolStr >, font_variations : Option < FontVariationSettings >, font_features : Option < "
            "FontFeatureSettings >"
        ),
    },
    "crates/fret-core/src/text/rich.rs": {
        "HoldAction": "texture : TextureId, uv : UvRect, tint : Color, progress : f32",
        "RichSpan": "range : Range < usize >, link_id : SmolStr",
        "RichSpanHit": "span : RichSpan, bounds : Rect",
        "RichTokenPaint": "slot : u64, visual : RichTokenVisual",
    },
    "crates/fret-core/src/text/semantics.rs": {
        "SemanticTextRun": (
            "bytes : Range < usize >, line : usize, bounds : Rect, direction : TextDirection, lengths : Vec < "
            "u8 >, word_starts : Vec < u8 >, positions : Vec < f32 >, widths : Vec < f32 >, hard_break : bool"
        ),
    },
    "crates/fret-core/src/text/style.rs": {
        "TextShadow": "offset : [ f32 ; 2 ], color : Color",
        "TextStroke": "width : f32, color : Color",
    },
    "crates/fret-core/src/tree/mod_runtime.rs": {
        "ModFrameDiagnostic": "mod_id : ModRuntimeId, diagnostic : ModRuntimeDiagnostic, blur : Option < ModBlurBreach >",
    },
    "crates/fret-core/src/tree/paint_slots.rs": {
        "ThemedBackground": "gradient : Option < PaintTemplateId >, image : Option < PaintTemplateId >",
    },
    "crates/fret-cpu/src/lib.rs": {
        "CpuTarget": (
            "pixels : & ' a mut [ u8 ], width : u32, height : u32, stride : usize, format : CpuPixelFormat, "
            "scale_factor : f32"
        ),
    },
    "crates/fret-cpu/src/texture.rs": {
        "CpuSampler": "filter : CpuTextureFilter, address : [ CpuTextureAddress ; 2 ]",
    },
    "crates/fret-data/src/action_wire.rs": {
        "ActionWireEnvelope": "action : String, payload : ActionWirePayload",
    },
    "crates/fret-data/src/asset.rs": {
        "AssetDependency": "uri : AssetUri, rev : u64, file_id : u32, namespace : SmolStr, projection : ImportProjection",
        "ImportEdge": (
            "directive : SourceSpan, alias : Option < SmolStr >, exported : bool, visibility : Visibility, "
            "selection : Option < Arc < [ ImportItem ] > >, target : u32"
        ),
        "ImportProjection": "activation : Option < SourceSpan >, imports : Vec < ImportEdge >",
    },
    "crates/fret-data/src/asset/live_ops.rs": {
        "LiveOpsEntry": "uri : AssetUri, sha256 : String",
    },
    "crates/fret-data/src/asset/visibility.rs": {
        "ImportItem": "name : SmolStr, alias : Option < SmolStr >, span : SourceSpan, alias_span : SourceSpan",
        "VisibleBinding": "spelling : & ' a str, kind : SymbolKind, declaration_name : & ' a str, declaration : SourceSpan",
    },
    "crates/fret-data/src/atlas.rs": {
        "AtlasPage": "image : AssetUri, size : [ u32 ; 2 ]",
        "AtlasPlacement": (
            "page : u16, bounds : Rect, transform : Affine2d, uv : UvRect, nine_slice : Option < "
            "NineSliceInsets >"
        ),
        "AtlasSprite": (
            "page : u16, frame : AtlasRect, source_size : [ u32 ; 2 ], trim_offset : [ u32 ; 2 ], rotated : "
            "bool, slice : Option < AtlasSlice >"
        ),
    },
    "crates/fret-data/src/blueprint.rs": {
        "BlueprintEntry": "name : Option < SmolStr >, value : PropExpr, span : SourceSpan",
        "BlueprintManifest": (
            "read_paths : Vec < ManifestEntry >, write_paths : Vec < ManifestEntry >, actions : Vec < "
            "ManifestEntry >, templates : Vec < ManifestEntry >, assets : Vec < ManifestEntry >, input_roles "
            ": Vec < ManifestEntry >"
        ),
        "BlueprintNode": "tag : SmolStr, entries : Arc < [ BlueprintEntry ] >, span : SourceSpan, exported : bool",
        "ManifestEntry": (
            "name : SmolStr, span : SourceSpan, channel : Option < VectorChannel >, instance_local : bool, "
            "local_declaration : Option < SourceSpan >"
        ),
    },
    "crates/fret-data/src/expr.rs": {
        "LocalizationCall": (
            "key : & ' a str, attr : Option < & ' a str >, domain : Option < & ' a str >, names : & ' a [ "
            "SmolStr ], has_context : bool, has_plural : bool, inline_count : usize, range : Option < ( u32 , "
            "u32 ) >"
        ),
    },
    "crates/fret-data/src/expr/catalog.rs": {
        "CatalogSignature": (
            "domain : Option < SmolStr >, key : SmolStr, attr : Option < SmolStr >, has_base_message : bool, "
            "arguments : Arc < [ ( SmolStr , ExprType ) ] >"
        ),
        "ExprType": "kind : ValueKind, nullable : bool",
        "LocalizationProfile": (
            "default_domain : Option < SmolStr >, catalogs : Option < Arc < [ CatalogSignature ] > >, strict "
            ": bool"
        ),
    },
    "crates/fret-data/src/expr/path.rs": {
        "PathAccess": "base : P, channel : Option < VectorChannel >",
    },
    "crates/fret-data/src/frame.rs": {
        "FrameEnvironment": "root : NodeId, surface : SurfaceEnvironment, system_locale : Option < & ' a str >",
        "FrameMountInputs": (
            "metrics : Option < SurfaceFrameInput >, frame_epoch : Option < u64 >, environment : Option < "
            "FrameEnvironment < ' a > >"
        ),
        "SurfaceFrame": (
            "tree : & ' a mut UiTree, store : & ' a mut DataStore, text : & ' a mut TextLayoutCache, "
            "paint_cache : & ' a mut PaintCache, draw_list : & ' a mut DrawList"
        ),
        "SurfaceFrameResult": "repainted : bool, motion_busy : bool, wake : fret_core :: WakeDemand",
    },
    "crates/fret-data/src/i18n.rs": {
        "InputPrompt": "width : f32, height : f32, alt : SmolStr",
    },
    "crates/fret-data/src/patch/admission.rs": {
        "GpuAdmissionBudget": (
            "isolated_layers : u64, nesting_depth : u64, backdrop_blurs : u64, blur_radius : u64, clip_paths "
            ": u64, offscreen_samples : u64"
        ),
    },
    "crates/fret-data/src/patch/attachments.rs": {
        "DecoratorAttachment": "decorator : NodeId, primary : NodeId, route : Option < SmolStr >",
    },
    "crates/fret-data/src/patch/mod.rs": {
        "BundleRowTemplate": "site : ( u16 , u32 ), reference : SmolStr, entry : SmolStr",
        "CustomPropSpec": "name : & ' static str, kind : ValueKind, required : bool",
        "EditorSubmitProvenance": "editor : OccupantId, draft_revision : u64, path_revision : u64",
        "MountOwnership": "parent : NodeId, child : NodeId",
        "ReloadEvidence": (
            "key : Option < SmolStr >, handle : Option < SmolStr >, instance : Option < InstanceId >, ordinal "
            ": Option < usize >"
        ),
        "ReloadResources": (
            "retained_state : ReloadDecision, editor : ReloadDecision, ime : ReloadDecision, focus : "
            "ReloadDecision, capture : ReloadDecision, host_children : ReloadDecision, presence : "
            "ReloadDecision, event_route : ReloadDecision"
        ),
        "ReloadSurvivor": (
            "previous : NodeId, current : Option < NodeId >, site : Span, current_site : Option < Span >, "
            "evidence : ReloadEvidence, decision : ReloadDecision, resources : ReloadResources"
        ),
    },
    "crates/fret-data/src/patch/virtual_adapter/window.rs": {
        "VirtualAxisWindow": (
            "count : usize, visible : Range < usize >, sticky : Vec < usize >, pinned : Vec < usize >, sizes "
            ": VirtualAxisSize"
        ),
        "VirtualCell": (
            "row_key : ValueKey, col_key : ValueKey, row_index : i64, col_index : i64, region : "
            "VirtualRegion, value : T"
        ),
        "VirtualReadingAnchor": "key : ValueKey, within_item_offset : f32",
        "VirtualRevision": "generation : u64, revision : u64",
        "VirtualWindowItem": (
            "row : usize, column : Option < usize >, value : UiValue, fields : Vec < super :: "
            "VirtualFieldSource >"
        ),
    },
    "crates/fret-data/src/reflect.rs": {
        "ChannelMeta": "channel : VectorChannel, label : & ' static str",
        "FieldMeta": (
            "path : SmolStr, label : SmolStr, category : Option < SmolStr >, kind : FieldKind, read_only : "
            "bool, unit : Option < SmolStr >, precision : Option < u8 >, step : Option < f64 >, tooltip : "
            "Option < SmolStr >"
        ),
        "FieldRejection": "code : SmolStr, message : SmolStr",
        "UiSchema": "type_name : SmolStr, fields : Vec < FieldMeta >",
    },
    "crates/fret-data/src/runtime/bundle.rs": {
        "DagSource": "opcode : u8, a : u16, b : u16, ty : u16",
    },
    "crates/fret-data/src/runtime/bundle/pools.rs": {
        "AssetDescriptor": "digest : [ u8 ; 1 6 ], path_id : u32, byte_len : u32, decoded_bytes : u32, kind : u8",
    },
    "crates/fret-data/src/runtime/bundle/symbols.rs": {
        "Constant": "ty : u16, value : ConstantValue",
    },
    "crates/fret-data/src/runtime/mount.rs": {
        "ModMount": "id : Option < ModRuntimeId >, stale_parts : usize",
    },
    "crates/fret-data/src/runtime/mount/reflection.rs": {
        "BundleAction": "descriptor : ActionDesc, name : Option < & ' a str >, payload_type : Option < u16 >",
        "BundleEntryPort": (
            "descriptor : EntryPortDesc, name : Option < & ' a str >, type_id : Option < u16 >, event_fields "
            ": Vec < ( Option < & ' a str > , u16 ) >"
        ),
        "BundleExtern": "descriptor : ExternSlotDesc, name : & ' a str, type_id : u16",
    },
    "crates/fret-data/src/schema.rs": {
        "ControlAttachError": (
            "tag : & ' static str, part : & ' static str, span : crate :: SourceSpan, kind : "
            "ControlAttachErrorKind"
        ),
        "ControlMetadata": (
            "focus_owner : Option < PartId >, active_descendant_target : Option < PartId >, keyed_parts : & ' "
            "static [ PartId ], visual_outputs : & ' static [ & ' static str ], parked_input_keepalive : bool"
        ),
        "ControlPortSpec": (
            "phase : PortPhase, name : & ' static str, kind : PortKind, default_prop : Option < & ' static "
            "str >, request_action : Option < & ' static str >"
        ),
        "PartSpec": (
            "name : & ' static str, min_count : usize, max_count : Option < usize >, required_when : Option < "
            "& ' static str >, placement : PartPlacement, live_bindings : bool, paired_key : Option < & ' "
            "static str >, role : PartRole, routes : & ' static [ & ' static str ]"
        ),
        "PortDomainSpec": (
            "port : & ' static str, row_key : bool, integer_prop : Option < & ' static str >, nullable_prop : "
            "Option < & ' static str >"
        ),
        "ProjectionSpec": (
            "part : Option < PartId >, role : SemanticsRole, pseudo_states : PseudoState, state_attrs : & ' "
            "static [ & ' static str ]"
        ),
        "PropSchema": (
            "name : & ' a str, kind : PropType, edge : Option < ( & ' a str , & ' static [ & ' static str ; 6 "
            "] ) >"
        ),
        "PropSpec": "name : & ' static str, kind : PropType, required : bool",
        "PropertyCoercionSpec": "property : & ' static str, runtime : & ' static str, conversion : PropertyCoercion",
        "ResetSpec": (
            "id : & ' static str, revoke : & ' static [ & ' static str ], restore : & ' static [ & ' static "
            "str ]"
        ),
    },
    "crates/fret-data/src/schema/descriptor.rs": {
        "AdapterDescriptor": (
            "id : String, viewport : String, topology : AdapterTopology, dimensions : u32, capacity : u32, "
            "reset : String, lease : String, row_type : Option < String >, cell_type : Option < String >, "
            "writable_fields : BTreeSet < String >"
        ),
        "AssetDescriptor": "id : String, codec : String, capabilities : BTreeSet < String >",
        "DescriptorError": "String",
        "DirectiveDescriptor": (
            "key : String, payload : String, owners : BTreeSet < String >, capabilities : BTreeSet < String "
            ">, dependencies : BTreeSet < String >"
        ),
        "EventDescriptor": "key : String, owner : String, payload : PayloadDescriptor",
        "FieldDescriptor": "key : String, kind : String, nullable : bool, required : bool, writable : bool",
        "FocusDescriptor": "owner : String, parked_input : bool",
        "GroupDescriptor": "id : String, properties : BTreeSet < String >",
        "NamedPayloadField": "name : String, kind : String, nullable : bool",
        "OutputDescriptor": (
            "key : String, source : String, owner : OutputOwner, kind : String, visibility : "
            "OutputVisibility, usage : OutputUse"
        ),
        "PartDescriptor": (
            "id : String, role : PartRole, placement : Placement, min : u32, parent : Option < String >, "
            "required_when : Option < String >, max : Option < u32 >, key : Option < String >, pair : Option "
            "< String >, routes : BTreeSet < String >"
        ),
        "PortDescriptor": (
            "id : String, property : String, default : Option < String >, request : Option < String >, phase "
            ": PortPhase, commit : Vec < CommitPolicy >"
        ),
        "PortDomainDescriptor": (
            "port : String, row_key : bool, integer_prop : Option < String >, nullable_prop : Option < String "
            ">"
        ),
        "PropertyCoercionDescriptor": "property : String, runtime : String, conversion : PropertyCoercion",
        "PropertyDescriptor": (
            "key : String, kind : String, nullable : bool, modes : BTreeSet < BindingMode >, forward : bool, "
            "port : Option < String >, aliases : BTreeSet < String >, codec : Option < String >, required : "
            "bool, default : Option < WireValue >, effects : BTreeSet < PropertyEffect >"
        ),
        "PublicPartDescriptor": "key : String, part : String, cardinality : PublicCardinality, style_groups : BTreeSet < String >",
        "ResetDescriptor": "id : String, revoke : BTreeSet < String >, restore : BTreeSet < String >",
        "SlotDescriptor": (
            "id : String, mode : SlotMode, exports : Vec < SlotExportDescriptor >, required : bool, part : "
            "Option < String >"
        ),
        "SlotExportDescriptor": "name : String, kind : String, nullable : bool",
        "TypeDescriptor": "id : String, codec : String, fields : Vec < FieldDescriptor >",
        "UniformDescriptor": (
            "name : String, kind : UniformType, offset : u32, required : bool, semantic : Option < "
            "UniformSemantic >, default : Option < WireValue >"
        ),
        "VariantCaseDescriptor": "name : String, payload : Option < String >, fields : Option < Vec < NamedPayloadField > >",
        "VariantDescriptor": (
            "id : String, kind : VariantKind, cases : Vec < VariantCaseDescriptor >, tag_field : Option < "
            "String >"
        ),
        "VirtualSourceDescriptor": "slot : String, rows : String",
    },
    "crates/fret-data/src/schema/manifest.rs": {
        "EngineRegistryPins": (
            "intrinsics : String, codecs : String, directives : String, capabilities : String, reflection : "
            "String"
        ),
        "EngineSchemaManifest": (
            "descriptor_schema : u32, engine_contract : u32, tags : Vec < TagPin >, general_properties : "
            "String, intrinsics : String, codecs : String, directives : String, effects : String, "
            "capabilities : String, reflection : String"
        ),
        "TagPin": "package : String, key : String, contract : u32, descriptor : String",
    },
    "crates/fret-data/src/store/attribution.rs": {
        "WriteAttribution": (
            "source : WriteSource, root : PathId, epoch : Option < PublishBatchId >, caused_by : Option < "
            "PathId >, transaction : Option < TransactionId >, revision : u64"
        ),
    },
    "crates/fret-data/src/store/diagnostics.rs": {
        "BindingSubscriber": "tree : TreeId, node : NodeId, property : & ' a str",
        "PathInspection": (
            "id : PathId, name : Option < & ' a str >, origin : PathOrigin, kind : Option < ValueKind >, "
            "value : InspectedValue < ' a >, dependencies : Vec < PathId >, dependents : Vec < PathId >, "
            "subscribers : Vec < BindingSubscriber < ' a > >, revision : Option < u64 >, writable : bool"
        ),
    },
    "crates/fret-data/src/value.rs": {
        "ValueKeyError": "ValueKind",
    },
    "crates/fret-devtools/src/elements.rs": {
        "ElementRow": (
            "node : NodeId, occupant : OccupantId, depth : usize, label : SmolStr, branch : bool, expanded : "
            "bool, selected : bool"
        ),
    },
    "crates/fret-devtools/src/events.rs": {
        "RouteTrace": (
            "surface : SurfaceOrigin, target : Option < NodeId >, seat : SeatId, kind : RouteKind, consumed : "
            "bool"
        ),
    },
    "crates/fret-devtools/src/observe.rs": {
        "FrameCounters": (
            "live_nodes : usize, spawned : usize, removed : usize, invalidations : usize, layout_passes : "
            "usize, affine_refreshes : usize, input_events : usize, draw_commands : usize, glyphs : usize"
        ),
        "Invalidation": "node : NodeId, occupant : OccupantId, flags : DirtyFlags, cause : InvalidationCause",
    },
    "crates/fret-devtools/src/overlays.rs": {
        "BatchTrace": "rect : Rect, instance_start : u32, reason : BatchBreakReason",
        "OverlayDescriptor": "node : Option < NodeId >, kind : OverlayKind, rect : Rect, color : Option < Color >",
        "OverlayToggles": "box_model : bool, clips : bool, dirty : bool, batches : bool",
    },
    "crates/fret-devtools/src/perf.rs": {
        "FrameTiming": "frame : u64, stages : BTreeMap < TimingStage , StageTiming >",
        "StageTiming": "cpu : Option < Duration >, gpu : Option < Duration >",
        "TimingSeries": "stage : TimingStage, device : TimingDevice",
    },
    "crates/fret-devtools/src/skin.rs": {
        "DevToolsParts": (
            "panel : NodeId, elements : NodeId, element_rows : NodeId, style : NodeId, store : NodeId, events "
            ": NodeId, perf : NodeId, perf_plot : NodeId"
        ),
    },
    "crates/fret-devtools/src/why_not.rs": {
        "InputDiagnostic": (
            "sequence : u64, route : & ' a RoutingTraceEntry, explanation : & ' static str, "
            "blocker_pointer_filter : Option < PointerFilter >, blocker_clip_axes : Option < [ bool ; 2 ] >, "
            "blocker_layer : Option < LayerKind >, blocker_exiting : bool"
        ),
        "LayoutBlame": (
            "node : NodeId, bounds : Rect, parent : Option < NodeId >, parent_bounds : Option < Rect >, "
            "content_bounds : Option < Rect >, parent_content_bounds : Option < Rect >, layout_metrics : [ "
            "f32 ; 4 ], available_size : Option < [ f32 ; 2 ] >, overflow : [ Overflow ; 2 ], clip_axes : [ "
            "bool ; 2 ], display : Display, flex_shrink : f32, scroll_limit : [ f32 ; 2 ], issues : Vec < "
            "LayoutIssue >"
        ),
        "WakeDiagnostics": (
            "surface : NodeId, monotonic_ns : u64, demand : WakeDemand, sources : Vec < EffectiveWakeSource "
            ">, leases : Vec < WakeLeaseSnapshot >"
        ),
    },
    "crates/fret-devtools/src/why_not/reactive.rs": {
        "NodeDependencyTrace": "node : NodeId, bindings : Vec < ReactiveBinding >, graph : ReactiveEdgeDiagnostic",
        "ReactiveBinding": "path : PathId, tree : TreeId, node : NodeId, property : SmolStr",
        "ReactiveEdge": "source : PathId, dependent : PathId",
        "ReactiveEdgeDiagnostic": (
            "roots : Vec < PathId >, paths : Vec < ReactivePath >, upstream : Vec < ReactiveEdge >, "
            "downstream : Vec < ReactiveEdge >, subscribers : Vec < ReactiveBinding >, truncated : bool"
        ),
        "ReactivePath": "id : PathId, name : Option < SmolStr >, redacted : bool",
    },
    "crates/fret-devtools/src/workbench/inspector.rs": {
        "InspectorPass": (
            "frame : Option < u64 >, rollback : Option < RollbackBanner < ' a > >, geometry : & ' a DrawList, "
            "panel : & ' a DrawList, fonts : & ' a TextLayoutCache"
        ),
        "RollbackBanner": "bounds : Rect, message : & ' a str",
    },
    "crates/fret-devtools/src/workbench/inspector/telemetry.rs": {
        "FrameOverlay": "bounds : Rect, node : u64, kind : FrameOverlayKind",
    },
    "crates/fret-devtools/src/workbench/literals.rs": {
        "TextEdit": "range : ByteRange, replacement : String",
    },
    "crates/fret-devtools/src/workbench/mock/chaos.rs": {
        "ChaosBench": (
            "zero_numbers : bool, arabic_rtl : bool, glyphs : Option < ChaosGlyphs >, elevated_hdr : bool, "
            "reject_writes : bool, latency_frames : u32"
        ),
        "ChaosSeed": "u64",
    },
    "crates/fret-devtools/src/workbench/mock/schema.rs": {
        "MockAction": "name : SmolStr, payload : Option < MockInput >, bound : bool",
        "MockExtern": "path : SmolStr, input : MockInput, read_only : bool, bound : bool",
        "MockField": "name : SmolStr, input : MockInput",
        "MockVariant": "name : SmolStr, payload : Option < MockInput >, named_fields : bool",
    },
    "crates/fret-loader/src/admission.rs": {
        "PoolRelocationBase": (
            "static_ink_base : u32, static_grad_base : u32, bg_image_base : u32, text_metrics_base : u32, "
            "sizing_clamp_base : u32, calc_base : u32, skin_lut_base : u32, keyframe_base : u32, dag_base : "
            "u32, font_base : u32, asset_base : u32, type_base : u16"
        ),
        "StaticAdmissionSummary": (
            "offscreen_layers : u16, dynamic_ink_slots : u16, dynamic_gradient_slots : u16, "
            "dynamic_clamp_calc_slots : u16, concurrent_anim_tracks : u16, max_blur_radius_dp : f32, "
            "font_atlas_bytes : u32, texture_atlas_bytes : u32, pkg_semver : [ u16 ; 3 ], target_min_semver : "
            "[ u16 ; 3 ], target_max_excl_semver : [ u16 ; 3 ], has_target_range : bool"
        ),
    },
    "crates/fret-loader/src/error.rs": {
        "SafeBytes": "& ' a [ u8 ]",
    },
    "crates/fret-loader/src/expr_dag.rs": {
        "DagVerification": (
            "role : BundleRole, owner_kind : DagOwnerKind, allow_mod_hdr_headroom : bool, "
            "expected_result_ty_id : u16"
        ),
    },
    "crates/fret-loader/src/host_bus.rs": {
        "ActionDesc": "key_hash : u64, payload_layout_hash : u64, action_id : u32, payload_byte_size : u32, flags : u32",
        "ControlWrapDesc": "controller_tag_hash : u64, protocol_hash : u64, tag_id : u32, flags : u32",
        "EntryPortDesc": (
            "comp_name_hash : u64, port_name_hash : u64, type_layout_hash : u64, port_kind : EntryPortKind, "
            "flags : u8, port_id : u16"
        ),
        "ExternSlotDesc": (
            "key_hash : u64, type_layout_hash : u64, slot_id : u32, byte_size : u32, byte_align : u16, flags "
            ": u16"
        ),
    },
    "crates/fret-loader/src/ink_and_text.rs": {
        "BgImageTemplateDesc": (
            "asset_id : u32, tint : InkSlotId, fit : u8, repeat : u8, sampling : u8, flags : u8, slice_top : "
            "f32, slice_bottom : f32, slice_start : f32, slice_end : f32"
        ),
        "GradientTemplateDesc": (
            "kind : u8, stop_count : u8, flags : u16, angle_or_from_rad : f32, center_x : f32, center_y : "
            "f32, stops_ink : [ InkSlotId ; 8 ], stops_pos : [ f32 ; 8 ]"
        ),
        "TextStyleTokenSlots": (
            "present_mask : u32, font_family_id : u32, font_weight : u16, locale_id : u16, font_style : u8, "
            "font_numeric : u8, overflow_wrap : u8, font_size_parts : ( u32 , u32 ), line_height_bits : u32, "
            "letter_spacing_parts : ( u32 , u32 )"
        ),
    },
    "crates/fret-loader/src/schema.rs": {
        "DirectiveArgument": (
            "name : & ' static str, kind : & ' static str, positional : bool, required : bool, keywords : & ' "
            "static [ & ' static str ], aliases : & ' static [ & ' static str ], keyword_list : bool, example "
            ": Option < & ' static str >"
        ),
        "DirectiveSchema": (
            "name : & ' static str, target : DirectiveTarget, arguments : & ' static [ DirectiveArgument ], "
            "description : & ' static str"
        ),
        "QueryField": "root : QueryRoot, name : & ' static str, slot : u16, type_id : u16, description : & ' static str",
    },
    "crates/fret-render/src/draw_list.rs": {
        "BgImagePaint": "index : BgImagePayloadIndex, opacity : f32, rtl : bool",
        "DrawListCacheKey": "id : u64, revision : u64, font_scope : FontScope",
        "FontScope": "namespace : u64, revision : u64",
    },
    "crates/fret-render/src/font.rs": {
        "FontSource": (
            "data : & ' a [ u8 ], index : u32, normalized_coords : & ' a [ i16 ], embolden : bool, "
            "skew_degrees : Option < f32 >"
        ),
    },
    "crates/fret-render/src/glyph.rs": {
        "GammaParams": "gamma : f32, contrast : f32, gamma_ratios : [ f32 ; 4 ]",
    },
    "crates/fret-render/src/icon.rs": {
        "IconPath": (
            "data : Cow < ' static , str >, style : IconStyle, line_cap : StrokeLineCap, line_join : "
            "StrokeLineJoin"
        ),
    },
    "crates/fret-render/src/paint_payload.rs": {
        "BgImagePayloadIndex": "u32",
        "BgImageRomTemplate": (
            "asset_id : u32, tint : PaintInkRef, fit : u8, repeat : u8, sampling : u8, flags : u8, "
            "slice_insets : [ f32 ; 4 ]"
        ),
        "GradientPayloadIndex": "u32",
        "GradientRomTemplate": (
            "kind : u8, stop_count : u8, flags : u16, angle_or_from_rad : f32, center : [ f32 ; 2 ], "
            "stops_ink : [ PaintInkRef ; MAX_GRADIENT_STOPS ], stops_pos : [ f32 ; MAX_GRADIENT_STOPS ]"
        ),
        "PaintInkRef": "u32",
        "PaintPayloadCacheKey": "id : u64, revisions : [ u64 ; 2 ], lengths : [ usize ; 2 ]",
    },
    "crates/fret-render/src/quad_shader.rs": {
        "ShaderModuleSource": "path : & ' a str, source : & ' a str",
    },
    "crates/fret-render/src/raster/glyph.rs": {
        "GlyphRaster": "scale : f32, zoom : f32, offset : [ f32 ; 2 ], snap : bool",
        "GlyphVariant": "glyph : GlyphKey, stroke_q4 : u16, subpixel_x : u8, hint_mode : bool",
    },
    "crates/fret-render/src/raster/image.rs": {
        "RasterImage": "content : RasterContent, placement : RasterPlacement, data : Vec < u8 >",
    },
    "crates/fret-render/src/raster/scaler.rs": {
        "GlyphBitmap": "bounds : Rect, hint_independent : bool, outline : bool",
    },
    "crates/fret-render/src/sprite.rs": {
        "NineSliceStyle": "horizontal_stretch : AxisStretchMode, vertical_stretch : AxisStretchMode, omit_center : bool",
        "SpriteRadialFill": "amount : f32, start_angle : f32, clockwise : bool",
    },
    "crates/fret-render/src/visual.rs": {
        "BoxShadow": "offset : [ f32 ; 2 ], blur : f32, spread : f32, color : Color, inset : bool",
        "ResolvedShadow": "offset : [ f32 ; 2 ], blur : f32, spread : [ f32 ; 2 ], color : Color, inset : bool",
    },
    "crates/fret-syntax/src/cst.rs": {
        "GreenToken": "kind : SyntaxKind, width : u32",
    },
    "crates/fret-syntax/src/diagnostic.rs": {
        "Diagnostic": (
            "code : DiagnosticCode, range : TextRange, related : Vec < TextRange >, inferred : bool, message "
            ": String"
        ),
    },
    "crates/fret-syntax/src/lexer.rs": {
        "LexToken": "kind : K, range : TextRange",
        "LexerCheckpoint": "offset : u32, token_index : usize",
    },
    "crates/fret-syntax/src/span.rs": {
        "TextEdit": "range : TextRange, replacement : String",
    },
    "crates/fret-wgpu/src/renderer/prepare.rs": {
        "InstanceUpload": (
            "queue : & ' a wgpu :: Queue, encoder : & ' a mut wgpu :: CommandEncoder, belt : & ' a mut wgpu "
            ":: util :: StagingBelt"
        ),
    },
    "crates/fret-wgpu/src/renderer/record.rs": {
        "RenderSlotCall": (
            "id : u32, bounds : Rect, scissor_px : [ u32 ; 4 ], target : PassTargetKey, backdrop_prefix : "
            "bool"
        ),
    },
    "crates/fret-wgpu/src/staging.rs": {
        "FrameRingUpload": "encoder : & ' a mut wgpu :: CommandEncoder, ring : & ' a mut StagingRing",
    },
    "kits/fret-bindgen/src/lib.rs": {
        "Generated": "code : String, dependencies : Vec < AssetUri >, manifest : BindingManifest",
    },
    "kits/fret-bindgen/src/manifest.rs": {
        "BindingManifest": (
            "schema_hash : HostSchemaHash, engine_schema_digest : Option < String >, type_signatures : "
            "BTreeMap < String , String >, paths : Vec < BindingPath >, actions : BTreeMap < String , "
            "BindingPayload >, entry_ports : Vec < EntryPort >, dependencies : Vec < DependencyPin >, symbols "
            ": Vec < SymbolAnchor >"
        ),
        "BindingPath": "name : String, writable : bool, rust_type : String",
        "BindingPayloadField": "name : String, source_type : String, rust_type : String",
        "DependencyPin": "uri : AssetUri, revision : u64, namespace : String",
        "EntryPort": (
            "entry_hash : u64, name_hash : u64, type_layout_hash : u64, kind : EntryPortKind, required : "
            "bool, inout : bool, id : u16"
        ),
    },
    "kits/fret-bindgen/src/symbol_index.rs": {
        "SymbolAnchor": (
            "fret_uri : Option < AssetUri >, fret_offset : usize, fret_name : String, host_name : Option < "
            "String >, symbol : String, kind : & ' static str, rust_line : usize"
        ),
    },
    "kits/fret-cli/src/dtcg.rs": {
        "ColorLayer": (
            "theme : String, high_contrast : bool, namespace : String, slots : BTreeMap < String , ColorSlot "
            ">"
        ),
        "ColorSlot": "uri : AssetUri, start : u32, end : u32, line : usize, column : usize, color : Option < Color >",
    },
    "kits/fret-cli/src/dtcg/source.rs": {
        "Module": "syntax : ast :: Module, imports : BTreeMap < String , AssetUri >",
    },
    "kits/fret-datetime/src/calendar.rs": {
        "CalendarCell": (
            "date : Date, in_current_month : bool, is_today : bool, is_disabled : bool, is_selected : bool, "
            "is_range_start : bool, is_range_end : bool, is_in_range : bool, is_in_preview_range : bool, "
            "is_focused : bool"
        ),
        "CalendarOptions": (
            "week_start : WeekStart, number_of_months : usize, paged_navigation : bool, fixed_weeks : bool, "
            "selection_mode : CalendarSelectionMode, constraint : DateConstraint, today : Option < Date >"
        ),
        "DateConstraint": (
            "min_date : Option < Date >, max_date : Option < Date >, filter : Option < DateFilter >, min_span "
            ": Option < u32 >, max_span : Option < u32 >, exclude_disabled : bool"
        ),
        "WeekStart": "Weekday",
    },
    "kits/fret-datetime/src/calendar_data.rs": {
        "CalendarData": (
            "locale : & ' static str, weekdays_short : [ & ' static str ; 7 ], weekdays_full : [ & ' static "
            "str ; 7 ], months : [ & ' static str ; 1 2 ], am : & ' static str, pm : & ' static str, eras : [ "
            "& ' static str ; 2 ], first_day_of_week : u8"
        ),
    },
    "kits/fret-datetime/src/date_field.rs": {
        "DateFieldOptions": (
            "format : DateFormatSpec, constraint : DateConstraint, wrap : bool, labels : [ SmolStr ; 3 ], "
            "placeholders : [ SmolStr ; 3 ]"
        ),
        "DateSegmentValue": "value : Option < i16 >, min : i16, max : i16, text : SmolStr",
    },
    "kits/fret-datetime/src/edit.rs": {
        "PickerEdit": "tx : TransactionId, key : Option < PickerEditKey >, phase : EditPhase, baseline : T, value : T",
    },
    "kits/fret-datetime/src/format.rs": {
        "CalendarLocaleLabels": (
            "weekdays_short : [ SmolStr ; 7 ], weekdays_full : [ SmolStr ; 7 ], months : [ SmolStr ; 1 2 ], "
            "am : SmolStr, pm : SmolStr, eras : [ SmolStr ; 2 ], first_day_of_week : Weekday"
        ),
        "TimeFormatSpec": "hour_cycle : HourCycle, show_seconds : bool",
    },
    "kits/fret-datetime/src/time_picker.rs": {
        "SegmentValue": "segment : TimeSegment, value : i8, min : i8, max : i8, step : u16, text : SmolStr",
        "TimePickerOptions": (
            "format : TimeFormatSpec, labels : CalendarLocaleLabels, step_minutes : u16, step_seconds : u16, "
            "step_policy : TimeStepPolicy, min_time : Option < Time >, max_time : Option < Time >, "
            "slot_interval_minutes : Option < NonZeroU16 >"
        ),
        "TimeSlot": "time : Time, label : SmolStr",
    },
    "kits/fret-dockspace/src/input.rs": {
        "DockPointerButton": "device : InputDeviceId, pointer : PointerId, button : PointerButton",
        "PaneCapture": "placement : PanePlacement, local : [ f32 ; 2 ]",
    },
    "kits/fret-dockspace/src/measure.rs": {
        "StaticMetrics": "pane_sizing : PaneSizing",
    },
    "kits/fret-dockspace/src/pane.rs": {
        "PanePlacement": "surface : SurfaceId, item : ItemId, layout_bounds : Rect, clip : Rect",
    },
    "kits/fret-dockspace/src/surface.rs": {
        "PresentedTab": "tabs_node : NodeId, key : TabKey, item : Option < ItemId >, bounds : Rect, selected : bool",
        "SolvedOpenPopup": (
            "tabs_node : NodeId, anchor : LogicalRect, menu : SolvedPopupMenu, members : Vec < TabMemberInfo "
            ">"
        ),
    },
    "kits/fret-dockspace/src/workspace.rs": {
        "WorkspaceError": "DockError",
    },
    "kits/fret-fluent/src/cldr.rs": {
        "ListPatterns": "pair : & ' static str, start : & ' static str, middle : & ' static str, end : & ' static str",
        "NumberSymbols": (
            "decimal : & ' static str, group : & ' static str, plus : & ' static str, minus : & ' static str, "
            "digits : & ' static str, minimum_grouping_digits : u8"
        ),
    },
    "kits/fret-fluent/src/cldr/calendar.rs": {
        "CalendarData": (
            "locale : & ' static str, weekdays_short : [ & ' static str ; 7 ], weekdays_full : [ & ' static "
            "str ; 7 ], months : [ & ' static str ; 1 2 ], am : & ' static str, pm : & ' static str, eras : [ "
            "& ' static str ; 2 ], first_day_of_week : u8"
        ),
    },
    "kits/fret-fluent/src/number.rs": {
        "FluentInteger": "value : i64, options : FluentNumberOptions",
        "FluentUnsignedInteger": "value : u64, options : FluentNumberOptions",
    },
    "kits/fret-game/src/chat.rs": {
        "ChatProjection": "opacity : f32, open : bool, pointer_filter : PointerFilter",
        "ChatTiming": "hold_seconds : f32, fade_in_seconds : f32, fade_out_seconds : f32",
    },
    "kits/fret-game/src/combat.rs": {
        "Aura": "key : K, priority : i32, remaining : Option < f32 >",
        "AuraProjection": "aura : & ' a Aura < K >, data_expiring : bool",
        "BossPhaseBarProjection": (
            "stack_count : u64, fill : f32, phase_notches : & ' a [ BossPhaseNotch ], stagger : f32, "
            "combo_damage : u64"
        ),
        "DamageNumberEvent": "amount : f32, critical : bool",
        "DamageNumberMotion": "duration : f32, drift : [ f32 ; 2 ], arc_height : f32",
        "DamageNumberProjection": "event : DamageNumberEvent, offset : [ f32 ; 2 ], alpha : f32",
        "FeedEntry": "key : K, payload : T, count : u32, remaining : f32",
        "WorldInteractCandidate": "key : K, in_range : bool",
    },
    "kits/fret-game/src/compass.rs": {
        "CompassProjection": "x : f32, delta_deg : f32, edge : Option < CompassEdge >, elevation : Elevation",
    },
    "kits/fret-game/src/inventory.rs": {
        "CompareTooltip": "primary : Rect, comparison : Rect, side : PlacementSide",
        "InventoryMove": (
            "tx : TransactionId, seat : SeatId, item : u64, from : InventoryPlacement, to : "
            "InventoryPlacement"
        ),
        "InventoryPlacement": "anchor : GridCell, size : [ usize ; 2 ], rotation : InventoryRotation",
        "InventoryPreview": "item : u64, placement : InventoryPlacement, fit : Result < ( ) , InventoryFitError >",
    },
    "kits/fret-game/src/materials.rs": {
        "GameMaterialRecipe": (
            "id : & ' static str, payload_bytes : u8, uniforms : & ' static [ MaterialUniformSlot ], wgsl : & "
            "' static str"
        ),
        "MaskedReticleParams": (
            "spread : f32, thickness : f32, hit_flash : f32, inner_mask : f32, reticle_color : [ f32 ; 4 ], "
            "hit_color : [ f32 ; 4 ]"
        ),
        "MaterialUniformSlot": "name : & ' static str, fret_property : & ' static str, byte_offset : u8, byte_len : u8",
        "RadialSweepParams": (
            "progress : f32, start_angle_rad : f32, inner_radius : f32, outer_radius : f32, active_color : [ "
            "f32 ; 4 ], track_color : [ f32 ; 4 ]"
        ),
        "SegmentedGaugeParams": (
            "fill : f32, segments : f32, gap : f32, ghost : f32, fill_color : [ f32 ; 4 ], track_color : [ "
            "f32 ; 4 ], ghost_color : [ f32 ; 4 ]"
        ),
        "UiParticlesParams": "base_particle : u32, particle_count : u32, softness : f32, time : f32",
    },
    "kits/fret-game/src/minimap.rs": {
        "MinimapIcon": "position : [ f32 ; 2 ], counter_rotation_rad : f32, clamped : bool",
    },
    "kits/fret-game/src/narrative.rs": {
        "TimingWindow": "start : f32, end : f32",
    },
    "kits/fret-game/src/particles.rs": {
        "ParticleArrival": "position : [ f32 ; 2 ], user_data : u32",
    },
    "kits/fret-game/src/particles/spawn.rs": {
        "ParticleInit": (
            "position : [ f32 ; 2 ], velocity : [ f32 ; 2 ], lifetime : f32, size : f32, aspect_ratio : f32, "
            "rotation_rad : f32, angular_velocity_rad : f32, size_curve : ScalarCurve, color_curve : "
            "ColorCurve, particle_shape : ParticleShape, blend : ParticleBlend, align_to_velocity : bool, "
            "user_data : u32"
        ),
    },
    "kits/fret-game/src/skill_graph.rs": {
        "SkillEdge": "from : SkillNodeId, to : SkillNodeId",
        "SkillNode": "id : SkillNodeId, position : [ f32 ; 2 ]",
    },
    "kits/fret-game/src/spatial.rs": {
        "MarkerCluster": "id : u64, position : [ f32 ; 2 ], members : SmallVec < [ u64 ; 4 ] >",
        "MarkerRayDepth": "marker_t : f32, scene_t : Option < f32 >",
        "OffscreenIndicator": "position : [ f32 ; 2 ], angle_rad : f32, behind_camera : bool",
        "WorldMarker": "id : u64, position : [ f32 ; 3 ]",
        "WorldMarkerProjection": "id : u64, placement : WorldMarkerPlacement, occluded : bool",
    },
    "kits/fret-game/src/stack.rs": {
        "InputPrompt": "visual_id : SmolStr, accessible_id : SmolStr",
        "InputRoutePolicy": "mode : InputMode, cursor_lock : Option < CursorLock >, camera_look : CameraLookMask",
    },
    "kits/fret-game/src/strategy.rs": {
        "ActionPreviewDelta": "key : RowKey, from_index : Option < usize >, to_index : Option < usize >",
    },
    "kits/fret-game/src/telemetry.rs": {
        "HitmarkerProjection": "kind : HitmarkerKind, alpha : f32",
        "MuzzleParallax": "lateral_offset : [ f32 ; 2 ], forward_depth : f32",
        "ReticleProjection": "spread_radius : f32, center_offset : [ f32 ; 2 ], hitmarker : Option < HitmarkerProjection >",
        "ThreatProjection": "bearing_rad : f32, strength : f32, hits : u32, alpha : f32",
    },
    "kits/fret-grid/src/lib.rs": {
        "Cell": "row : usize, column : usize",
        "GridCategory": "key : RowKey, label : String",
        "GridItem": "key : RowKey, value : UiValue",
        "GridPlan": (
            "visible_rows : Range < usize >, visible_columns : Range < usize >, rows : Range < usize >, "
            "columns : Range < usize >, content_size : [ f64 ; 2 ], scroll_offset : [ f64 ; 2 ], sticky : "
            "Option < RowKey >, tiles : Vec < GridTile >"
        ),
        "GridSection": "category : Option < GridCategory >, items : Vec < GridItem >",
        "GridTile": "slot : GridSlot, cell : Cell, rect : GridRect",
    },
    "kits/fret-table/src/analytics.rs": {
        "ColumnFacets": "unique_counts : Vec < ( UiValue , usize ) >, min_max : Option < [ UiValue ; 2 ] >",
    },
    "kits/fret-table/src/columns.rs": {
        "ColumnDef": "key : ColumnKey, size : f32, min_size : f32, max_size : f32, visible : bool, pin : ColumnPin",
        "ColumnOrderChange": "column : ColumnKey, from : usize, to : usize",
        "ColumnState": "key : String, size : f32, visible : bool, pin : ColumnPin",
        "TableColumnMove": "source : ColumnKey, target : ColumnKey, zone : DropZone",
        "VisibleColumn": "key : ColumnKey, index : usize, pin : ColumnPin, x : f64, width : f64, visible : bool",
    },
    "kits/fret-table/src/headers.rs": {
        "ColumnGroup": "key : RowKey, label : RowKey, children : Vec < ColumnGroupChild >",
        "HeaderCell": (
            "kind : HeaderKind, pin : ColumnPin, first_column : usize, col_span : usize, row_span : usize, x "
            ": f64, width : f64, visible : bool"
        ),
        "HeaderRow": "depth : usize, cells : Vec < HeaderCell >",
    },
    "kits/fret-table/src/lib.rs": {
        "TableRowMove": "source : RowKey, target : RowKey, zone : DropZone",
        "VisibleRow": "row : TableRow, index : usize, y : f64, height : f64, sticky : bool, visible : bool",
        "WindowRequest": (
            "viewport : [ f64 ; 2 ], scroll : [ f64 ; 2 ], overscan : [ usize ; 2 ], row_anchor : "
            "ScrollAnchor, sticky_groups : bool, pinned_rows : & ' a [ RowKey ]"
        ),
    },
    "kits/fret-table/src/marquee.rs": {
        "TableMarquee": "target : MarqueeTarget, start : [ f64 ; 2 ], end : [ f64 ; 2 ]",
    },
    "kits/fret-table/src/mount/gestures.rs": {
        "ColumnDropSlot": "movement : TableColumnMove, pin : ColumnPin, x : f64",
    },
    "kits/fret-table/src/rows.rs": {
        "Row": "key : RowKey, parent : Option < RowKey >, cells : BTreeMap < ColumnKey , UiValue >",
        "SortColumn": "column : ColumnKey, direction : SortDirection",
        "TableRow": "key : TableRowKey, depth : usize, has_children : bool, expanded : bool",
    },
    "kits/fret-test/src/driver.rs": {
        "MotionSettlement": "settled : bool, reasons : Vec < WakeReason >",
        "SurfaceState": (
            "epoch : u64, capture_id : CaptureId, tree : SurfaceTree, frame : crate :: golden :: CpuCapture, "
            "motion : MotionSettlement"
        ),
        "SurfaceTree": "capture_id : CaptureId, focused : Option < ElementToken >, elements : Vec < SurfaceElement >",
    },
    "kits/fret-test/src/golden.rs": {
        "CpuCapture": "image : RgbaImage, stats : CpuFrameStats",
        "GoldenTolerance": "max_channel_delta : u8, max_differing_pixels : usize",
    },
    "kits/fret-test/src/layout_anomalies.rs": {
        "LayoutAnomaly": "node : NodeId, kind : LayoutAnomalyKind",
    },
    "kits/fret-test/src/lib.rs": {
        "Budget": (
            "spawned : Option < usize >, layout_passes : Option < usize >, allocations : Option < u64 >, "
            "draw_calls : Option < u32 >, uploaded_bytes : Option < u64 >"
        ),
        "Frame": (
            "elapsed : Duration, stats : CoreFrameStats, repainted : bool, motion_busy : bool, wake : "
            "fret_core :: WakeDemand"
        ),
        "Output": "actions : Vec < UiAction >, cues : Vec < UiCue >, confirmations : Vec < ConfirmationRequest >",
    },
    "kits/fret-test/src/matrix/drivers/collection.rs": {
        "CarouselDriver": "previous : & ' a str, next : & ' a str",
        "CollectionDriver": "list : & ' a str, trigger : Option < & ' a str >",
    },
    "kits/fret-test/src/matrix/drivers/form.rs": {
        "FormDriver": "trigger : & ' a str",
    },
    "kits/fret-test/src/matrix/drivers/game.rs": {
        "InputCaptureDriver": "trigger : & ' a str",
        "MultiSeatDriver": "primary : SeatId, secondary : SeatId",
        "SlotTransferDriver": "source : & ' a str, dest : & ' a str",
        "TypewriterDriver": "advance : & ' a str",
    },
    "kits/fret-test/src/matrix/drivers/menu.rs": {
        "MenuDriver": "trigger : & ' a str",
    },
    "kits/fret-test/src/matrix/drivers/overlay.rs": {
        "OverlayDriver": "trigger : & ' a str, panel : & ' a str, close : & ' a str",
    },
    "kits/fret-test/src/matrix/drivers/studio.rs": {
        "ScrubberDriver": "handle : & ' a str, input : & ' a str",
        "TreeViewDriver": "root : & ' a str",
    },
    "kits/fret-test/src/matrix/mod.rs": {
        "MatrixConfig": "modalities : & ' a [ Modality ], perturbations : & ' a [ Perturbation ], oracles : StepOracles",
        "MatrixFailure": (
            "case : String, skin : SkinVariant, modality : Modality, perturbation : Perturbation, step_index "
            ": usize, step : String, source : Box < StepError >"
        ),
        "StepOracles": "mask : OracleMask, frame_step : Duration, frame_budget : usize",
    },
    "kits/fret-test/src/matrix/pages.rs": {
        "PageCoverage": "oracle : PageOracle, probes : usize",
    },
    "kits/fret-test/src/reports.rs": {
        "FrameSteps": "last : Frame, work : WorkCounts",
        "JUnitCase": "name : & ' a str, duration : Duration, failure : Option < & ' a str >",
        "WorkCounts": (
            "bindings_evaluated : Option < usize >, style_recomputes : Option < usize >, layout_passes : "
            "usize, text_shapes : Option < usize >, paint_extractions : usize, draw_cmds : usize, "
            "warm_heap_allocs : Option < u64 >"
        ),
    },
    "kits/fret-test/src/stateful/mod.rs": {
        "Observations": (
            "checked_frames : usize, preserved_list_anchors : usize, offscreen_list_pin : bool, "
            "pending_offscreen_focus : usize, cancelled_offscreen_focus : usize, revealed_offscreen_focus : "
            "usize, ime_preedit : bool, ime_row_reuse : bool, ime_cancelled : bool, ime_committed : bool, "
            "awaiting_receipt : bool, immediate_receipts : usize, delayed_receipts : usize, rejected_receipts "
            ": usize, stale_receipt_during_edit : bool, rejected_patches : usize, rejected_patch_with_preedit "
            ": bool, overlay_anchor_retirements : usize, overlay_anchor_width_resizes : usize, "
            "clipped_anchors : usize, detached_anchors : usize, removal_storm : bool, gesture_storms : usize, "
            "gesture_winners : usize, edit_begins : usize, edit_commits : usize, edit_cancels : usize, "
            "retired_edit_occupants : usize, seat_storms : usize, seat_disconnects : usize, "
            "drag_reload_escapes : usize, virtual_filter_cycles : usize, preference_toggles : usize, "
            "preference_toggles_with_overlay : usize, ime_external_replaces : usize, accesskit_actions : "
            "usize, caption_updates : usize, pin_submissions : usize, tab_selections : usize, "
            "hold_completions : usize, hold_cancellations : usize, virtual_accesskit_reveals : usize, "
            "palette_pending_reveals : usize, palette_query_reranks : usize, palette_reconciled_reveals : "
            "usize, palette_blocked_enters : usize, palette_executions : usize, tree_drag_invalidations : "
            "usize, tree_drag_slot_reuses : usize, tree_drag_stale_samples : usize, "
            "tree_drag_concurrent_seats : usize, tree_drag_drops : usize, menu_corridor_wheels : usize, "
            "menu_hover_switches : usize, menu_context_reopens : usize, menu_reloads : usize, "
            "hover_warm_reopens : usize, hover_seat_retirements : usize, toast_swipe_dismissals : usize, "
            "toast_slot_reuses : usize, toast_timer_resumes : usize, gesture_nest_carousel_wins : usize, "
            "gesture_nest_drawer_wins : usize, gesture_nest_scroll_wins : usize, gesture_nest_cancels : "
            "usize, form_validation_receipts : usize, form_submit_acks : usize, form_submit_rejections : "
            "usize, form_submit_retirements : usize, range_commits : usize, range_cancels : usize, "
            "game_seat_retirements : usize, game_slot_transfers : usize, game_radial_selections : usize, "
            "game_capture_bindings : usize"
        ),
    },
    "kits/fret-test/src/tape.rs": {
        "TapeEntry": "at : Duration, delta : TapeDelta",
        "TapeReplay": "frames : usize, final_image : Option < RgbaImage >",
    },
    "kits/fret-timeline/src/controller.rs": {
        "ScrubEvent": "id : TransactionId, phase : EditPhase, time_secs : f64",
    },
    "kits/fret-timeline/src/controller/authoring.rs": {
        "TimelineKeyInput": "key : & ' a KeyCode, modifiers : Modifiers, seat : SeatId, pane : TimelinePane, bounds : Rect",
    },
    "kits/fret-timeline/src/curve_editor.rs": {
        "TangentHandle": "track : TrackId, key : CurveKeyId, side : TangentSide, point : [ f64 ; 2 ]",
    },
    "kits/fret-timeline/src/dopesheet.rs": {
        "TrackRow": "index : usize, track : & ' a TimelineTrack, bounds : Rect",
    },
    "kits/fret-timeline/src/key_data.rs": {
        "ClipboardKey": "track : TrackId, time_offset : f64, value : TimelineKeyValue",
    },
    "kits/fret-timeline/src/model.rs": {
        "EventKey": "id : u64, time_secs : f64, label : SmolStr",
        "Keyframe": "id : KeyId, time_secs : f64",
    },
    "kits/fret-timeline/src/render.rs": {
        "TimelineStyle": (
            "background : Color, alternate_row : Color, selected_row : Color, minor_grid : Color, major_grid "
            ": Color, key : Color, selected_key : Color, playhead : Color, curves : [ Color ; 4 ]"
        ),
    },
    "kits/fret-timeline/src/time_axis.rs": {
        "RulerTick": "time_secs : f64, screen_x : f64, frame : i64, major : bool, label : SmolStr",
    },
    "kits/fret-timeline/src/transport.rs": {
        "LoopRegionView": "region : LoopRegion, screen : [ f64 ; 2 ], handles : [ bool ; 2 ]",
        "TimeRangeBarView": "domain : TimeRange, window : TimeRange, fractions : [ f64 ; 2 ]",
        "TimelineMarker": "id : MarkerId, time : f64, label : SmolStr",
        "TimelineMarkerView": "marker : & ' a TimelineMarker, screen_x : f64, dragging : bool",
        "TransportCommit": "gesture : TransportGesture, receipt : Option < Receipt >",
        "TransportGesture": "target : TransportTarget, id : TransactionId, phase : EditPhase",
    },
    "kits/fret-tooling/src/catalog.rs": {
        "TagScope": (
            "package : String, aliases : BTreeMap < String , String >, imports : Vec < String >, "
            "import_packages : BTreeMap < String , String >"
        ),
    },
    "kits/fret-tooling/src/catalog/project.rs": {
        "ProjectCatalogError": "path : PathBuf, code : & ' static str, message : String",
    },
    "kits/fret-tooling/src/compiler_diagnostics.rs": {
        "RelatedSpan": "uri : String, span : ByteSpan, message : String",
    },
    "kits/fret-tooling/src/diagnostics.rs": {
        "QuickFix": "title : String, revision : String, edits : Vec < TextEdit >",
        "SourceDiagnostic": (
            "code : SourceDiagnosticCode, severity : Severity, uri : String, revision : String, primary : "
            "Span, related : Vec < Location >, message : String, inferred : bool, help : Option < String >, "
            "fixes : Vec < QuickFix >"
        ),
    },
    "kits/fret-tooling/src/edit_batch.rs": {
        "FileEdits": "uri : String, version : String, edits : Vec < TextEdit >",
        "SourceEditBatch": "files : Vec < FileEdits >",
    },
    "kits/fret-tooling/src/oracle/annotate.rs": {
        "OverlayMark": (
            "id : String, rule_id : String, node_key : Option < String >, finding : usize, bounds : Option < "
            "Rect >, pixel_box : [ u32 ; 4 ], badge_box : [ u32 ; 4 ]"
        ),
    },
    "kits/fret-tooling/src/oracle/baseline.rs": {
        "AuditBaselineEntry": (
            "rule : String, file : String, story : Option < String >, rationale : String, owner : String, "
            "expires : AuditDate"
        ),
        "AuditBaselineError": "line : usize, message : String",
    },
    "kits/fret-tooling/src/oracle/contrast.rs": {
        "TextContrastInput": (
            "tree : & ' a UiTree, node : NodeId, source : Option < LayoutSource < ' a > >, file_uris : & ' a "
            "BTreeMap < u32 , & ' a str >, viewport : Rect, paint : & ' a TextContrastPaint, root_font_size : "
            "f32, high_contrast : bool"
        ),
    },
    "kits/fret-tooling/src/oracle/descenders.rs": {
        "DescenderCheck": "sampled_glyphs : usize, findings : Vec < OracleFinding >",
    },
    "kits/fret-tooling/src/oracle/interactive.rs": {
        "FormResetFrame": "value : Option < f64 >, dirty : bool, invalid : bool, commits : usize, sensitive_redacted : bool",
        "FormResetReplay": (
            "initial : FormResetFrame, edited : FormResetFrame, reset : FormResetFrame, late_receipt : "
            "FormResetFrame, second_reset : FormResetFrame, late_receipt_accepted : bool"
        ),
        "InteractiveOverlayReplay": (
            "opened : bool, navigated : bool, preference_checks : Vec < PreferenceSnapshot >, "
            "select_exit_closed : bool, select_receipt_settled : bool, select_focus_restored : bool, "
            "dismiss_exit_closed : bool, dismiss_focus_restored : bool, final_idle : WakeObservation"
        ),
        "MixedChannelScrubObservation": (
            "initial_values : Vec < f64 >, edited_values : Vec < f64 >, expected_delta : Option < f64 >, "
            "expected_scale : Option < f64 >, tolerance : f64"
        ),
        "ModalExitProbe": "seat : SeatId, target : NodeId, point : [ f32 ; 2 ]",
        "OverlayOutsidePressReplay": "opening : u64, after_inside_release : Option < u64 >, after_outside_down : Option < u64 >",
        "PreferenceSnapshot": (
            "preference : PreferenceKind, overlay_still_open : bool, focus_inside_overlay : bool, "
            "visible_in_viewport : bool, wake : WakeObservation"
        ),
        "ProportionalLockObservation": (
            "initial_values : & ' a [ f64 ], preview_values : & ' a [ f64 ], accepted_while_pending : & ' a [ "
            "f64 ], displayed_after_rejection : & ' a [ f64 ], accepted_after_rejection : & ' a [ f64 ], "
            "expected_ratio : f64, tolerance : f64"
        ),
        "SeatModalProbe": (
            "seat : SeatId, seat_generation : u64, panel : NodeId, modal : NodeId, focus : Option < NodeId >, "
            "open_generation : Option < u64 >"
        ),
    },
    "kits/fret-tooling/src/oracle/layout.rs": {
        "LayoutInput": (
            "tree : & ' a UiTree, root : NodeId, source : Option < LayoutSource < ' a > >, text : & ' a mut "
            "TextLayoutCache, text_scale : f32, policy : LayoutPolicy"
        ),
        "LayoutInspection": "nodes : Vec < LayoutNode >, issues : Vec < LayoutIssue >, text_scale : Option < OracleFinding >",
        "LayoutIssue": "node : NodeId, kind : LayoutIssueKind, finding : OracleFinding",
        "LayoutNode": "node : NodeId, position : LayoutPosition, bounds : Option < Rect >",
        "LayoutSource": (
            "store : & ' a DataStore, mount : & ' a MountedBundle, blueprint : Option < & ' a UiBlueprint "
            ">, uri : & ' a str"
        ),
    },
    "kits/fret-tooling/src/oracle/mod.rs": {
        "BaselineEvidence": "owner : String, rationale : String, expires : String, expired : bool",
        "OracleFinding": (
            "rule_id : String, verdict : OracleVerdict, severity : OracleSeverity, status : OracleStatus, "
            "message : String, node_key : Option < String >, node_id : Option < NodeId >, visual_bounds : "
            "Option < Rect >, overflow_px : Option < [ f32 ; 4 ] >, related_spans : Vec < RelatedSpan >, "
            "applicability : Applicability, measurements : Measurements, repro : Option < OracleRepro >, "
            "coverage_limit : Option < CoverageLimit >, baseline : Option < BaselineEvidence >"
        ),
        "OracleReport": (
            "schema_version : u32, verdict : OracleVerdict, cannot_satisfy_constraints : bool, findings : Vec "
            "< OracleFinding >"
        ),
        "OracleRepro": (
            "viewport : [ u32 ; 2 ], theme : String, text_scale : f32, warmup_frames : u32, sampled_frames : "
            "u32, steps : Vec < String >"
        ),
    },
    "kits/fret-tooling/src/oracle/wake.rs": {
        "NumberFieldRepeatSample": "at_ns : u64, value : Option < f64 >, demand : WakeDemand, captures : usize",
        "WakeAttribution": "source : WakeSourceKind, node_id : Option < NodeId >, node_key : Option < String >",
        "WakeObservation": (
            "sources : Vec < WakeAttribution >, repainted : bool, motion_busy : bool, pending_layout_feedback "
            ": bool"
        ),
    },
    "kits/fret-tooling/src/overlay.rs": {
        "SourceOverlay": "provider : & ' a mut dyn AssetProvider, sources : & ' a BTreeMap < String , Source >",
    },
    "kits/fret-tooling/src/patch.rs": {
        "PatchBatch": "protocol : u32, baseline : String, ops : Vec < PatchOp >",
        "PatchBefore": "parent : PatchTarget, anchor : PatchTarget, previous : Option < PatchTarget >",
        "PatchContext": (
            "ordered_projections : Vec < PatchProjection >, ordered_imports : Vec < PatchImport >, "
            "package_uris : BTreeMap < String , String >, descriptor_digest : String, profile_digest : "
            "String, catalog_digest : String, reflection_digest : String, lock_digests : BTreeMap < String , "
            "String >"
        ),
        "PatchExpect": "presence : PatchPresence, declaration : Option < String >, binding : Option < BindingMode >",
        "PatchImport": "from : String, document : String, package : String, alias : Option < String >",
        "PatchNeighbors": "parent : PatchTarget, previous : Option < PatchTarget >, next : Option < PatchTarget >",
        "PatchNodeExpect": "kind : PatchRole, digest : String",
        "PatchPhysicalSite": "document : String, owner : String, path : Vec < usize >",
        "PatchPlan": (
            "baseline : String, approval : Option < String >, edits : BTreeMap < String , Vec < TextEdit > >, "
            "drafts : BTreeMap < String , Source >"
        ),
        "PatchProjection": "id : String, definition : PatchPhysicalSite, call_site : PatchPhysicalSite",
        "PatchSnapshot": (
            "entry : String, sources : BTreeMap < String , Source >, context : PatchContext, catalog : "
            "DescriptorCatalog, tag_scopes : BTreeMap < String , TagScope >"
        ),
        "PatchTarget": (
            "document : String, owner : String, kind : PatchRole, site : Vec < String >, path : Option < Vec "
            "< usize > >, projection : Option < String >, edit_scope : Option < PatchEditScope >, "
            "batch_handle : Option < String >"
        ),
    },
    "kits/fret-tooling/src/patch/impact.rs": {
        "AbiChange": "symbol : String, change : Change < Option < String > >",
        "Change": "before : T, after : T",
        "PatchImpactReport": (
            "survivors : Vec < ReloadSurvivor >, entering : Vec < NodeId >, presentation : Vec < "
            "PresentationChange >, bundle_hash : Change < String >, bindgen_abi : Vec < AbiChange >, privacy "
            ": Vec < PrivacyChange >, privacy_generation : Change < u64 >, gpu_quota : Option < Change < "
            "GpuAdmissionBudget > >"
        ),
        "PatchPreview": "tree : UiTree, store : DataStore, mount : MountedBundle",
        "PresentationChange": "node : NodeId, property : String, change : Change < Option < PresentationProperty > >",
        "PresentationProperty": "origin : & ' static str, value_digest : String, dependencies : Vec < String >",
        "PrivacyChange": "path : String, change : Change < Option < bool > >",
    },
    "kits/fret-tooling/src/project.rs": {
        "ProjectPackages": (
            "manifests : BTreeMap < PathBuf , PackageManifest >, dependencies : BTreeMap < PathBuf , BTreeMap "
            "< String , PathBuf > >"
        ),
    },
    "kits/fret-tooling/src/semantic.rs": {
        "Construct": "kind : SyntaxKind, span : Span, name : Option < String >, name_span : Option < Span >",
        "Deprecation": "note : Option < String >, since : Option < String >",
        "Import": (
            "path : String, span : Span, alias : Option < String >, scope : ByteSpan, exported : bool, "
            "visibility : Visibility, selection : Option < Vec < ImportSelection > >"
        ),
        "ImportSelection": "name : String, span : Span, alias : Option < Span >",
        "Location": "uri : String, revision : String, span : Span",
        "Symbol": (
            "name : String, kind : SymbolKind, span : Span, declaration : Span, scope : ByteSpan, exported : "
            "bool, visibility : Visibility, documentation : Option < String >, deprecation : Option < "
            "Deprecation >"
        ),
    },
    "kits/fret-tooling/src/semantic/assist.rs": {
        "Completion": "label : String, kind : CompletionKind, detail : String",
        "Hover": "span : Span, contents : String",
    },
    "kits/fret-tooling/src/semantic/module_scope.rs": {
        "SymbolSite": "index : & ' a DocumentIndex, id : usize",
    },
    "kits/fret-tooling/src/semantic/rename.rs": {
        "Projection": "index : & ' a DocumentIndex, imports : BTreeMap < String , String >",
        "RenameDocument": "document : String, revision : String, edits : Vec < TextEdit >",
    },
    "kits/fret-tooling/src/source.rs": {
        "TextEdit": "start : usize, end : usize, replacement : String",
    },
    "kits/fret-tooling/src/stories.rs": {
        "StoryCatalogError": "uri : AssetUri, kind : StoryError",
        "StoryHeader": (
            "id : String, title : String, symbols : Vec < String >, viewport : [ u32 ; 2 ], fixture : Option "
            "< StoryFixture >"
        ),
        "StorySnippet": "uri : AssetUri, span : Range < usize >, text : & ' source str",
    },
    "kits/fret-tooling/src/stress.rs": {
        "StressLimit": "name : String, reason : & ' static str",
    },
    "kits/fret-tooling/src/upgrade/merge.rs": {
        "MergeResult": (
            "output : String, local_changes : Vec < SemanticChange >, upstream_changes : Vec < SemanticChange "
            ">, conflicts : Vec < UpgradeConflict >"
        ),
        "SemanticChange": (
            "kind : ChangeKind, address : Vec < String >, before : Option < ByteSpan >, after : Option < "
            "ByteSpan >, from_parent : Option < Vec < String > >, to_parent : Option < Vec < String > >"
        ),
        "UpgradeConflict": (
            "address : Vec < String >, kind : ConflictKind, base : Option < String >, local : Option < String "
            ">, upstream : Option < String >"
        ),
    },
    "kits/fret-tooling/src/upgrade/mod.rs": {
        "BaseFileSnapshot": "sha256 : String, cst : Option < CstSnapshot >",
        "CstSnapshot": "grammar_revision : u32, syntax_sha256 : String",
        "FileDrift": "path : String, installed_sha256 : Option < String >, local_sha256 : Option < String >",
        "FileUpgrade": (
            "path : String, base_sha256 : Option < String >, before_sha256 : Option < String >, "
            "upstream_sha256 : Option < String >, after_sha256 : Option < String >, local_changes : Vec < "
            "SemanticChange >, upstream_changes : Vec < SemanticChange >, conflicts : Vec < UpgradeConflict >"
        ),
        "ProjectionSource": "package : String, version : String, revision : String, entry : String",
        "SyntaxError": "side : InputSide, code : fret_syntax :: DiagnosticCode, span : ByteSpan, message : String",
        "UpgradeState": "files : FileTree, lock : Vec < u8 >, snapshot : Vec < u8 >, base : FileTree",
    },
    "kits/fret-ui-assets/src/lib.rs": {
        "AssetBundleManifest": "schema_version : u32, bundle_id : String, version : String, packages : Vec < PackageManifest >",
        "AssetEntry": "uri : String, kind : AssetKind, content_hash : String, revision : u64, byte_len : usize",
        "PackageManifest": (
            "package_id : String, assets : Vec < AssetEntry >, required_kits : Vec < String >, l10n_uris : "
            "Vec < String >, sprite_uris : Vec < String >, cue_uris : Vec < String >"
        ),
    },
}

# These snapshots require live node identities or GPU handles.
NON_DEFAULTABLE = {
    ("crates/fret-core/src/state.rs", "SurfaceWakeSnapshot"): (
        "monotonic_ns : u64, wake : SurfaceWakeDemand, sources : Vec < EffectiveWakeSource >, "
        "leases : Vec < WakeLeaseSnapshot >"
    ),
    ("crates/fret-driver/src/surface/gpu.rs", "SharedGpuConfig"): (
        "instance : wgpu :: Instance, adapter : wgpu :: Adapter, device : wgpu :: Device, "
        "queue : wgpu :: Queue, required_features : wgpu :: Features, required_limits : wgpu :: Limits, "
        "errors : Arc < DeviceErrorState >"
    ),
}

DEFAULT_SEAMS = ("Options", "Config", "Settings", "Decoration", "Tokens", "Limits",
                 "Capabilities", "Policy", "Snapshot", "Descriptor", "QuadPaint",
                 "TexturePaint", "DecorationView")


def check_public_structs(
    sources: dict[Path, str],
    errors: list[str],
    *,
    check_stale: bool = False,
) -> None:
    for label, count, ceiling in (
        ("fixed ABI", sum(map(len, FIXED_RECORDS.values())), 118),
        ("evolution debt", sum(map(len, EXISTING_LITERAL_SEAMS.values())), 531),
        ("non-defaultable", len(NON_DEFAULTABLE), 2),
    ):
        if count > ceiling:
            errors.append(f"public struct {label} allowlist grew from {ceiling} to {count}")
    parsed = {}
    excluded = set()
    for path, source in sources.items():
        relative = path.relative_to(ROOT)
        if (path.suffix != ".rs" or relative.parts[0] not in ("crates", "kits")
                or relative.parts[2:3] != ("src",) or not any(word in source for word in ("struct", "mod", "fields_with_defaults"))):
            continue
        records, defaults, children = production_records(source)
        parsed[relative] = records, defaults
        base = relative.parent if relative.stem in ("lib", "mod", "main") else relative.with_suffix("")
        excluded.update(base.joinpath(*child) for child in children)
    matched_fixed: set[tuple[str, str]] = set()
    matched_debt: set[tuple[str, str]] = set()
    for path, (records, defaults) in parsed.items():
        if path.with_suffix("") in excluded or any(parent in excluded for parent in path.parents):
            continue
        key = path.as_posix()
        for qualified, fields, attrs, line in records:
            name = "::".join(qualified)
            if ["non_exhaustive"] in attrs:
                default = any(attr[:2] == ["derive", "("] and "Default" in attr for attr in attrs)
                if (name.endswith(DEFAULT_SEAMS) and not default and qualified not in defaults
                        and NON_DEFAULTABLE.get((key, name)) != fields):
                    errors.append(f"{key}:{line}: {name} needs Default for downstream configuration")
                continue
            fixed = FIXED_RECORDS.get(key, {}).get(name)
            debt = EXISTING_LITERAL_SEAMS.get(key, {}).get(name)
            if fixed == fields:
                matched_fixed.add((key, name))
            elif debt == fields:
                matched_debt.add((key, name))
            else:
                errors.append(f"{key}:{line}: {name} needs a private field or #[non_exhaustive] and Default")
    if check_stale:
        for label, table, matched in (
            ("fixed ABI", FIXED_RECORDS, matched_fixed),
            ("evolution debt", EXISTING_LITERAL_SEAMS, matched_debt),
        ):
            for key, entries in table.items():
                for name in entries:
                    if (key, name) not in matched:
                        errors.append(
                            f"{key}: stale public struct {label} allowlist entry {name}"
                        )


class _SourceTree(MutableMapping[Path, str]):
    """Keep Path lookups without WindowsPath folding distinct directory entries."""

    def __init__(self) -> None:
        self._entries: dict[str, tuple[Path, str]] = {}

    def __getitem__(self, path: Path) -> str:
        return self._entries[str(path)][1]

    def __setitem__(self, path: Path, text: str) -> None:
        self._entries[str(path)] = (path, text)

    def __delitem__(self, path: Path) -> None:
        del self._entries[str(path)]

    def __iter__(self) -> Iterator[Path]:
        return (path for path, _ in self._entries.values())

    def __len__(self) -> int:
        return len(self._entries)

    def copy(self) -> _SourceTree:
        tree = _SourceTree()
        tree._entries = self._entries.copy()
        return tree


class SourceFiles:
    """Share reads within one report, keeping unfiltered Rust trees distinct from pruned walks."""

    def __init__(self) -> None:
        self._text: dict[str, str] = {}
        self._rust_trees: dict[str, _SourceTree] = {}
        self._roots: dict[str, tuple[Path, ...]] = {}

    def read(self, path: Path, *, errors: str = "strict") -> str:
        key = str(path)
        if key not in self._text:
            if errors != "strict":
                return path.read_text(encoding="utf-8", errors=errors)
            self._text[key] = path.read_text(encoding="utf-8")
        return self._text[key]

    def rust_sources(self, directory: Path) -> _SourceTree:
        key = str(directory)
        if key not in self._rust_trees:
            tree = _SourceTree()
            for path in directory.rglob("*.rs"):
                tree[path] = self.read(path)
            self._rust_trees[key] = tree
        return self._rust_trees[key]

    def walk(self, roots: tuple[str, ...]) -> Iterator[Path]:
        for root in roots:
            if root not in self._roots:
                self._roots[root] = tuple(walk_source_roots((root,)))
            yield from self._roots[root]


# Native docking is the existing runtime bridge. Gallery examples and host
# integration tests exercise these kits through dev dependencies only.
HOST_EXAMPLE_KITS = {
    "fret-rich-doc", "fret-rich-editor",
    "fret-datetime", "fret-dopesheet", "fret-editor", "fret-game", "fret-graph",
    "fret-grid", "fret-table", "fret-tooling",
}


def normal_closure(start: str, packages: Mapping[str, dict]) -> set[str]:
    pending = [start]
    seen = set()
    while pending:
        name = pending.pop()
        if name in seen:
            continue
        seen.add(name)
        pending.extend(edge["name"] for edge in packages.get(name, {}).get("dependencies", [])
                       if edge.get("kind") != "dev")
    return seen


def check_workspace_edges(package: dict, errors: list[str], packages: Mapping[str, dict] | None = None) -> None:
    if not Path(package["manifest_path"]).is_relative_to(ROOT / "crates"):
        return
    owner = package["name"]
    for edge in package["dependencies"]:
        dep = edge["name"]
        forbidden = {
            "fret-core": {"fret-a11y", "fret-base", "fret-data", "fret-host"},
            "fret-a11y": {"fret-host"},
        }.get(owner)
        if forbidden and edge.get("kind") == "dev":
            reached = normal_closure(dep, packages or {}) & forbidden
            if reached:
                errors.append(f"{owner}: forbidden test dependency on {dep} via {sorted(reached)}")
        if dep not in KIT_DEPS and not Path(edge.get("path") or "").is_relative_to(ROOT / "kits"):
            continue
        if owner == "fret-host" and (
            (dep == "fret-dockspace" and edge.get("kind") is None)
            or (dep in HOST_EXAMPLE_KITS and edge.get("kind") == "dev")
            # Native host integration tests reuse the shared GPU golden renderer.
            or (dep == "fret-test" and edge.get("kind") == "dev"
                and edge.get("target") == 'cfg(not(target_arch = "wasm32"))'
                and edge.get("uses_default_features") is False)
        ):
            continue
        errors.append(f"{owner}: forbidden dependency on kit {dep} ({edge.get('kind') or 'normal'})")


def check_platform_nextest(members: set[str], workflow: str, errors: list[str]) -> None:
    """Require one unfiltered core CPU invocation covering all platform members."""
    for line in workflow.replace("\\\n", " ").splitlines():
        command = line.partition("#")[0].strip()
        if not command.startswith("cargo nextest run "):
            continue
        packages = set(re.findall(r"(?:^|\s)(?:-p\s+|--package[= ]+)([\w-]+)(?=\s|$)", command))
        if {"fret-core", "fret-host"} <= packages:
            missing = members - packages
            if not missing:
                return
            break
    else:
        missing = members
    for member in sorted(missing):
        errors.append(f".github/workflows/ci.yml: core CPU nextest command missing -p {member}")


def check_workspace(
    cargo: CargoQueries, manifest: str, allowed: dict[str, set[str]], errors: list[str],
    files: SourceFiles | None = None, metadata_cache: dict[str, dict] | None = None,
) -> dict[str, dict[str, str]]:
    files = files or SourceFiles()
    root_path = ROOT / manifest
    root = read_manifest(root_path)
    workspace = root["workspace"]
    workspace_lints = workspace.get("lints", {})
    # Workspace pins do not create dependency edges. Check dockspace ownership on actual members.
    pins = declared_package_names(workspace.get("dependencies", {}))
    check_dependency_policy(Path(manifest), pins - DOCKSPACE_PACKAGES, errors)
    member_manifests = {}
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
    if metadata_cache is not None:
        metadata_cache[manifest] = meta
    members = set(meta["workspace_members"])
    packages = {pkg["name"]: pkg for pkg in meta["packages"] if pkg["id"] in members}
    if manifest == "Cargo.toml":
        adapters = {name for name, pkg in packages.items()
                    if Path(pkg["manifest_path"]).match("platform/fret-platform-*/Cargo.toml")}
        check_platform_nextest(adapters, (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8"), errors)
    # Windows binding macros remain indirect, even when Cargo omits an inactive package.
    proc_macro_packages = {"windows-implement", "windows-interface"} | {
        pkg["name"] for pkg in meta["packages"]
        if any("proc-macro" in target["kind"] for target in pkg["targets"])
    }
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
            check_platform_adapter_dependencies(pkg, errors)

    unknown = sorted(set(packages) - set(allowed))
    if unknown:
        errors.append(
            f"{manifest}: unregistered workspace crate(s) {unknown}. "
            "Register their dependency boundaries in tools/check_boundaries.py."
        )

    missing = sorted(set(allowed) - set(packages))
    if missing:
        errors.append(f"{manifest}: registered crate(s) missing from workspace {missing}")

    graph = {pkg["name"]: pkg for pkg in meta["packages"] if pkg.get("source") is None}
    for name, pkg in sorted(packages.items()):
        error_count = len(errors)
        check_facade(pkg, errors)
        check_workspace_edges(pkg, errors, graph)
        path = Path(pkg["manifest_path"])
        relative = path.relative_to(ROOT)
        declared = {dep["name"] for dep in pkg["dependencies"]}
        check_dependency_policy(path, declared, errors)
        check_platform_adapter_dependencies(pkg, errors)
        direct_proc_macros = declared & proc_macro_packages
        if direct_proc_macros and relative.parts[0] in {"crates", "kits", "platform"}:
            errors.append(f"{name}: forbidden direct proc-macro dependencies {sorted(direct_proc_macros)}")

        include_dev = name in {"fret-driver", "fret-syntax", "fret-loader"} or name in PLATFORM_ADAPTER_CRATES
        dependencies = {
            dep["name"]
            for dep in pkg["dependencies"]
            if include_dev or dep.get("kind") != "dev"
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
                meta, name, PLATFORM_ADAPTER_CRATES, DRIVER_FORBIDDEN_FAMILIES, include_root_dev=True,
            )
            if chain:
                errors.append(f"{name}: forbidden platform dependency chain: {chain}")
        elif name in HOSTLESS and resolved_dependency_chain(meta, name, PLATFORM_ADAPTER_CRATES, set()):
            violation = confirmed_dependency_chain(
                cargo, manifest, name, PLATFORM_ADAPTER_CRATES, set(), all_features=True,
            )
            if violation:
                target, chain = violation
                errors.append(f"{name}: forbidden hostless platform dependency chain for {target}: {chain}")

        package_manifest = root if path == root_path else read_manifest(path)
        member_manifests[relative] = package_manifest
        if path != root_path:
            check_patches(relative, package_manifest, errors)
        local_lints = package_manifest.get("lints", {})
        lints = workspace_lints if local_lints.get("workspace") else local_lints
        if name in PLATFORM_ADAPTER_CRATES:
            adapter_manifest = Path("platform", name, "Cargo.toml")
            if relative != adapter_manifest:
                errors.append(f"{name}: expected {adapter_manifest.as_posix()}")
        if name in AUDITED_FFI_ADAPTERS:
            if local_lints.get("workspace") or local_lints.get("rust", {}).get("unsafe_op_in_unsafe_fn") != "deny":
                errors.append(f'{name}: expected local unsafe_op_in_unsafe_fn = "deny"')
        elif lints.get("rust", {}).get("unsafe_code") != "forbid":
            errors.append(f'{name}: expected unsafe_code = "forbid"')
        if name in ALLOWED_INTERNAL_DEPS and any(
            "proc-macro" in target["kind"] for target in pkg["targets"]
        ):
            errors.append(f"{name}: runtime crates cannot expose proc-macros")

        if name in RUNTIME_SOURCE_CRATES:
            check_runtime_sources(files.rust_sources(path.parent / "src"), errors)

        status = "OK" if len(errors) == error_count else "FAILED"
        print(f"  {name:16s}  [{status}]")

    check_dependency_closures(cargo, manifest, set(packages), errors)
    return dependency_requirements(manifest, workspace, member_manifests, errors)


def first_dependency_chain(
    cargo: CargoQueries, manifest: str, root: str, target: str, forbidden: set[str], families: set[str],
    *, edges: str = "normal,build", all_features: bool = False,
) -> str | None:
    feature_flags = ["--all-features"] if all_features else []
    output = cargo.output(
        "tree", "--locked", *feature_flags, "--manifest-path", manifest, "--package", root,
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


def check_markdown_dependency(workspace: dict, member: dict, errors: list[str]) -> None:
    # Cargo disallows `optional` in workspace.dependencies. The inheriting
    # member owns optionality and must not opt defaults back in.
    shared = workspace.get("workspace", {}).get("dependencies", {}).get("pulldown-cmark")
    local = member.get("dependencies", {}).get("pulldown-cmark")
    if not isinstance(shared, dict) or shared.get("default-features") is not False:
        errors.append("kits/Cargo.toml: pulldown-cmark must disable default-features")
    if (not isinstance(local, dict) or local.get("workspace") is not True
            or local.get("optional") is not True or local.get("default-features", False) is not False):
        errors.append("fret-rich-doc: pulldown-cmark must remain optional and inherit disabled defaults")
    for path, dep in (("kits/Cargo.toml", shared), ("kits/fret-rich-doc/Cargo.toml", local)):
        if isinstance(dep, dict):
            enabled = {"default", "html", "getopts"}.intersection(dep.get("features", ()))
            if enabled:
                errors.append(f"{path}: forbidden pulldown-cmark features: {', '.join(sorted(enabled))}")


def check_dependency_closures(cargo: CargoQueries, manifest: str, packages: set[str], errors: list[str]) -> None:
    for kit in sorted(packages & {"fret-editor-ai", "fret-editor-diff", "fret-editor-lsp", "fret-rich-doc", "fret-rich-editor"}):
        modes = ((), ("--no-default-features",))
        if kit in {"fret-rich-doc", "fret-rich-editor"}:
            modes += (("--all-features",),)
        if kit == "fret-rich-doc":
            check_markdown_dependency(read_manifest(ROOT / manifest),
                                      read_manifest(ROOT / "kits/fret-rich-doc/Cargo.toml"), errors)
            modes += tuple(("--features", name) for name in ("serde", "html", "markdown", "stream"))
        for flags in modes:
            tree = cargo.output(
                "tree", "--locked", *flags, "--manifest-path", manifest,
                "--package", kit, "--edges", "normal,build", "--target", "all",
                "--prefix", "depth", "--format", " {p}",
            )
            for line in tree.splitlines():
                depth, name, _ = line.split(maxsplit=2)
                if kit == "fret-rich-doc":
                    forbidden = (name.startswith("fret-") and name != "fret-editor-core"
                                 or name.startswith("tree-sitter")
                                 or name in {"getopts", "pulldown-cmark-escape"}
                                 or in_families(name, MINIMAL_FORBIDDEN_FAMILIES)
                                 or name in MINIMAL_FORBIDDEN | HOST_DEPS | {"parley", "taffy", "egui", "iced", "tokio", "tower-lsp-server"}
                                 or "--all-features" not in flags and (
                                     name.startswith("serde") and "serde" not in flags
                                     or name in {"pulldown-cmark", "unicase"} and not {"markdown", "stream"}.intersection(flags)))
                elif kit == "fret-rich-editor":
                    forbidden = (name.startswith(("fret-platform-", "tree-sitter")) or name in HOST_DEPS | {
                        "fret-base", "fret-data", "fret-loader", "fret-compiler", "fret-host",
                        "fret-wgpu", "fret-cpu", "fret-editor-treesitter",
                    })
                elif kit == "fret-editor-ai":
                    forbidden = name not in {"fret-editor-core", "fret-editor-diff", "unicode-segmentation"}
                elif kit == "fret-editor-diff":
                    forbidden = name not in {"fret-editor-core", "unicode-segmentation"}
                else:
                    forbidden = (name.startswith("fret-") and name != "fret-editor-core"
                                 or name in HOST_DEPS | {"tokio", "parley", "taffy", "tower-lsp-server"})
                if int(depth) and forbidden:
                    errors.append(f"{kit} {flags}: forbidden headless dependency: {name}")
    if "fret-editor-core" in packages:
        tree = cargo.output(
            "tree", "--locked", "--all-features", "--manifest-path", manifest,
            "--package", "fret-editor-core", "--edges", "normal,build", "--target", "all",
            "--prefix", "depth", "--format", " {p}",
        )
        for line in tree.splitlines():
            depth, name, _ = line.split(maxsplit=2)
            if int(depth) and name != "unicode-segmentation":
                errors.append(f"fret-editor-core: forbidden normal/build dependency in closure: {name}")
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
    *, edges: str = "normal,build", all_features: bool = False,
) -> tuple[str, str] | None:
    # The all-target tree may combine edges from incompatible platforms. Confirm
    # on a concrete target, keeping Cargo's distinction between host and target.
    if first_dependency_chain(
        cargo, manifest, root, "all", forbidden, families, edges=edges, all_features=all_features,
    ) is None:
        return None
    targets = subprocess.check_output(["rustc", "--print", "target-list"], cwd=ROOT, text=True)
    for target in dict.fromkeys((*CI_TARGETS, *targets.split())):
        if chain := first_dependency_chain(
            cargo, manifest, root, target, forbidden, families, edges=edges, all_features=all_features,
        ):
            return target, chain
    return None


def check_grammar_binding(errors: list[str]) -> None:
    """The generated grammar has exactly one foreign declaration and one conversion."""
    directory = ROOT / "editors/tree-sitter-fret"
    path = directory / "Cargo.toml"
    manifest = read_manifest(path)
    binding = directory / "bindings/rust/lib.rs"
    if (path.resolve() != path or manifest.get("package", {}).get("name") != "tree-sitter-fret"
            or manifest.get("lib", {}).get("path") != "bindings/rust/lib.rs" or binding.resolve() != binding):
        errors.append("tree-sitter-fret: expected editors/tree-sitter-fret/Cargo.toml and bindings/rust/lib.rs")
    if manifest.get("lints", {}).get("rust", {}).get("unsafe_op_in_unsafe_fn") != "deny":
        errors.append('tree-sitter-fret: expected unsafe_op_in_unsafe_fn = "deny"')
    for section, allowed in (("dependencies", {"tree-sitter-language"}), ("build-dependencies", {"cc"})):
        deps = manifest.get(section, {})
        if (set(deps) != allowed or any(isinstance(spec, dict) and spec.get("package", key) != key
                                       for key, spec in deps.items())
                or any(target.get(section) for target in manifest.get("target", {}).values())):
            errors.append(f"tree-sitter-fret: expected only {sorted(allowed)} in {section}")

    expected = [
        'unsafe extern "C" { fn tree_sitter_fret() -> *const (); }',
        'unsafe { LanguageFn::from_raw(tree_sitter_fret) }',
    ]
    for source in directory.rglob("*.rs"):
        if source.relative_to(directory).parts[0] in {"target", "node_modules"}:
            continue
        text = source.read_text(encoding="utf-8")
        lexed = list(rust_tokens(text))
        tokens = [token for token, _ in lexed]
        for i, (token, offset) in enumerate(lexed):
            if token != "unsafe":
                continue
            if source == binding and expected:
                pattern = [word for word, _ in rust_tokens(expected[0])]
                if tokens[i:i + len(pattern)] == pattern:
                    if "from_raw" in pattern and not text.startswith(expected[0], offset):
                        errors.append("tree-sitter-fret: expected single-line LanguageFn::from_raw binding")
                    expected.pop(0)
                    continue
            errors.append(f"tree-sitter-fret: unexpected unsafe in {source.relative_to(directory)}")
    if expected:
        errors.append("tree-sitter-fret: missing audited language binding")


def check_editor_isolation(cargo: CargoQueries, errors: list[str]) -> None:
    # Resolve each consumer independently, including optional features and build scripts.
    for manifest, root in (
        ("Cargo.toml", "fret-host"),
        ("kits/Cargo.toml", "fret-editor"),
        ("kits/Cargo.toml", "fret-rich-doc"),
        ("kits/Cargo.toml", "fret-rich-editor"),
        ("kits/Cargo.toml", "fret-editor-core"),
        ("site/wasm-demos/Cargo.toml", "fret-web-player"),
    ):
        try:
            violation = confirmed_dependency_chain(
                cargo, manifest, root, {"fret-editor-treesitter"}, {"tree-sitter"},
                edges="normal,build,dev", all_features=True,
            )
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            errors.append(f"{manifest}: could not check {root} for Tree-sitter leakage: {error}")
            continue
        if violation:
            target, chain = violation
            errors.append(f"{manifest}: forbidden Tree-sitter dependency chain for {target}: {chain}")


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


def check_host_sources(sources: Mapping[Path, str], errors: list[str]) -> None:
    host = ROOT / "crates" / "fret-host"
    for path, source in sorted(sources.items()):
        relative = path.relative_to(host)
        layer = relative.parts[1] if relative.parts[0] == "src" else ""
        inner_layer = layer in {"driver_core", "surface"}
        if not ("__private" in source or "include" in source or "path" in source
                or inner_layer and any(name in source for name in ("winit", "shell", "session", "app_host"))):
            continue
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


LOCK_TYPES = {"lock": "Mutex", "read": "RwLock", "write": "RwLock"}
RUST_CALL_PRECEDING_KEYWORDS = {
    "as", "await", "break", "else", "if", "in", "let", "loop", "match", "move", "ref", "return", "while",
}


def _collect_use_bindings(
    tokens: list[str], groups: dict[int, int], start: int, end: int, prefix: tuple[str, ...] = (),
) -> Iterator[tuple[str, tuple[str, ...]]]:
    if start < end and tokens[start] == "::":
        start += 1
    if start >= end:
        return
    if tokens[start] == "{" and start in groups:
        index = start + 1
        close = min(groups[start], end)
        while index < close:
            stop = rust_decl_end(tokens, groups, index, {",", "}"})
            yield from _collect_use_bindings(tokens, groups, index, min(stop, close), prefix)
            index = stop + 1
        return
    if start + 1 < end and tokens[start + 1] == "::":
        yield from _collect_use_bindings(tokens, groups, start + 2, end, prefix + (tokens[start],))
        return
    head = tokens[start]
    if head == "*":
        return
    target = prefix if head == "self" else prefix + (head,)
    if not target:
        return
    alias = tokens[start + 2] if start + 2 < end and tokens[start + 1] == "as" else target[-1]
    if alias != "_":
        yield alias, target


def _drop_aliases_at(
    tokens: list[str], groups: dict[int, int], site: int,
) -> tuple[set[str], set[str], set[str], set[str]]:
    enclosing: list[tuple[int, int, bool]] = [(0, len(tokens), False)]
    for open_idx, close_idx in sorted(groups.items()):
        if tokens[open_idx] == "{" and open_idx < site < close_idx:
            is_mod = open_idx >= 2 and tokens[open_idx - 2] == "mod"
            enclosing.append((open_idx + 1, close_idx, is_mod))

    drop_aliases = {"Drop"}
    ops_aliases: set[str] = set()
    std_aliases = {"std", "core"}
    parent_drop_aliases: set[str] = set()
    parent_ops_aliases: set[str] = set()

    for scope_start, scope_end, is_mod in enclosing:
        if is_mod:
            parent_drop_aliases = drop_aliases.copy()
            parent_ops_aliases = ops_aliases.copy()
            drop_aliases = {"Drop"}
            ops_aliases = set()
            std_aliases = {"std", "core"}

        bindings: list[tuple[str, tuple[str, ...]]] = []
        for idx in ungrouped_indices(groups, scope_start, scope_end):
            if tokens[idx] == "use" and tokens[idx + 1:idx + 2] != ["<"] and tokens[idx - 1:idx] != ["+"]:
                use_end = rust_decl_end(tokens, groups, idx + 1, {";"})
                bindings.extend(_collect_use_bindings(tokens, groups, idx + 1, use_end))

        if not bindings:
            continue

        base_drop = drop_aliases.copy()
        base_ops = ops_aliases.copy()
        bound_names = {alias for alias, _ in bindings}
        next_drop = drop_aliases - bound_names
        next_ops = ops_aliases - bound_names

        for _ in range(len(bindings) + 1):
            changed = False
            for alias, target in bindings:
                is_drop = (
                    (len(target) == 1 and target[0] in (next_drop | (base_drop if target[0] == "Drop" else set())))
                    or (len(target) == 2 and target[0] in next_ops and target[1] == "Drop")
                    or (len(target) == 2 and target[0] == "super" and target[1] in parent_drop_aliases)
                    or (len(target) == 3 and target[0] in std_aliases and target[1] == "ops" and target[2] == "Drop")
                    or (len(target) == 4 and target[0] in std_aliases and target[1] == "prelude" and target[3] == "Drop")
                )
                is_ops = (
                    (len(target) == 1 and target[0] in next_ops)
                    or (len(target) == 2 and target[0] == "super" and target[1] in parent_ops_aliases)
                    or (len(target) == 2 and target[0] in std_aliases and target[1] == "ops")
                )
                if is_drop and alias not in next_drop:
                    next_drop.add(alias)
                    changed = True
                if is_ops and alias not in next_ops:
                    next_ops.add(alias)
                    changed = True
            if not changed:
                break

        drop_aliases = next_drop
        ops_aliases = next_ops

    return drop_aliases, ops_aliases, std_aliases, parent_drop_aliases


def _is_std_drop_trait(
    tokens: list[str], groups: dict[int, int], impl_start: int, trait_end: int,
) -> bool:
    trait_start = impl_start + 1
    if trait_start < trait_end and tokens[trait_start] == "<":
        trait_start = rust_decl_end(tokens, groups, trait_start + 1, {">"}) + 1
    trait_tokens = tokens[trait_start:trait_end]
    if not trait_tokens:
        return False
    leading_colon = trait_tokens[0] == "::"
    if leading_colon:
        trait_tokens = trait_tokens[1:]
    if not trait_tokens or len(trait_tokens) % 2 == 0:
        return False
    if any(token != "::" for token in trait_tokens[1::2]):
        return False
    segments = tuple(trait_tokens[0::2])
    if len(segments) == 3 and segments[0] in {"std", "core"} and segments[1] == "ops" and segments[2] == "Drop":
        return True
    if len(segments) == 4 and segments[0] in {"std", "core"} and segments[1] == "prelude" and segments[3] == "Drop":
        return True
    if leading_colon:
        return False
    drop_aliases, ops_aliases, std_aliases, parent_drop_aliases = _drop_aliases_at(tokens, groups, impl_start)
    return (
        (len(segments) == 1 and segments[0] in drop_aliases)
        or (len(segments) == 2 and segments[0] in ops_aliases and segments[1] == "Drop")
        or (len(segments) == 2 and segments[0] == "super" and segments[1] in parent_drop_aliases)
        or (len(segments) == 3 and segments[0] in std_aliases and segments[1] == "ops" and segments[2] == "Drop")
        or (len(segments) == 4 and segments[0] in std_aliases and segments[1] == "prelude" and segments[3] == "Drop")
    )


def in_drop_impl(tokens: list[str], groups: dict[int, int], index: int) -> bool:
    for start in range(index):
        if tokens[start] != "impl":
            continue
        trait_end = rust_decl_end(tokens, groups, start + 1, {"for", "where", "{", ";", "="})
        if trait_end >= len(tokens) or tokens[trait_end] != "for":
            continue
        body = rust_decl_end(tokens, groups, trait_end + 1, {"{", ";"})
        if not (body < index < groups.get(body, body)):
            continue
        if _is_std_drop_trait(tokens, groups, start, trait_end):
            return True
    return False


def _call_identifier(token: str) -> bool:
    return isinstance(token, _RawIdentifier) or (
        token.isidentifier() and token not in RUST_CALL_PRECEDING_KEYWORDS
    )


def _ends_turbofish(tokens: list[str], openings: dict[int, int], end: int) -> bool:
    # In expression position generic arguments start with ::<. Skip nested
    # argument lists, function types and grouped const expressions as units.
    depth = 1
    i = end - 1
    while i >= 0:
        if i in openings:
            i = openings[i] - 1
            continue
        token = tokens[i]
        if token in {";", "{", "(", "["}:
            break
        if token == ">" and tokens[i - 1:i] != ["-"]:
            depth += 1
        elif token == "<":
            depth -= 1
            if depth == 0:
                return tokens[i - 1:i] == ["::"]
        i -= 1
    return False


def _after_grouping_parens(tokens: list[str], groups: dict[int, int], expr_end: int) -> int:
    end = expr_end
    if end + 1 >= len(tokens) or tokens[end + 1] != ")":
        return end
    openings = {close: start for start, close in groups.items()}
    while end + 1 < len(tokens) and tokens[end + 1] == ")":
        close = end + 1
        open_idx = openings.get(close)
        if open_idx is None:
            break
        prev = tokens[open_idx - 1] if open_idx > 0 else ""
        before = tokens[open_idx - 2] if open_idx >= 2 else ""
        macro = prev == "!" and _call_identifier(before)
        generic = prev == ">" and _ends_turbofish(tokens, openings, open_idx - 1)
        if macro or generic or prev in {")", "]"} or _call_identifier(prev):
            break
        if any(tokens[i] in {",", ";"} for i in ungrouped_indices(groups, open_idx + 1, close)):
            break
        end = close
    return end


def host_concurrency_issue(path: Path, tokens: list[str], groups: dict[int, int], index: int) -> str | None:
    method = tokens[index]
    if method not in LOCK_TYPES and method != "join":
        return None
    args = index + 1
    if index < 2 or tokens[args:args + 1] != ["("] or args not in groups:
        return None
    end = groups[args]
    method_call = tokens[index - 1] == "." and end == args + 1
    qualifier = tokens[index - 2] if tokens[index - 1] == "::" else None
    if method == "join":
        if (method_call or qualifier in {"JoinHandle", "ScopedJoinHandle"}) and in_drop_impl(tokens, groups, index):
            return "blocking join() in Drop; use the bounded worker shutdown helper"
    elif method_call or qualifier == LOCK_TYPES[method]:
        after_expr = _after_grouping_parens(tokens, groups, end)
        if tokens[after_expr + 1:after_expr + 5] == [".", "ok", "(", ")"]:
            return f".{method}().ok() discards lock poison; handle PoisonError explicitly or propagate it"
    return None


def check_host_concurrency_hygiene(sources: Mapping[Path, str], errors: list[str]) -> None:
    host = ROOT / "crates/fret-host/src"
    for path, line, issue in production_rust_violations(sources, host_concurrency_issue, markers=("join", "ok")):
        if path.is_relative_to(host) or path.is_relative_to(ROOT / "platform"):
            errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: {issue}")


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


def base_seat_api(_path: Path, tokens: list[str], _groups: dict[int, int], index: int) -> str | None:
    if index > 0 and tokens[index - 1] in {".", "::"} and tokens[index] in BASE_SEAT_APIS:
        return tokens[index]
    return None


def check_base_seat_hygiene(sources: Mapping[Path, str], errors: list[str]) -> None:
    """Ratchet: fret-base production code must use explicit seat and input context APIs."""
    for path, line, api in production_rust_violations(sources, base_seat_api, markers=tuple(BASE_SEAT_APIS)):
        if api in BASE_SEAT_APIS:
            report_path = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else str(path)
            errors.append(f"{report_path}:{line}: {BASE_SEAT_APIS[api]}")



def implicit_primary_call(path: Path, tokens: list[str], groups: dict[int, int], index: int) -> str | None:
    api = base_seat_api(path, tokens, groups, index)
    if api in {"can_interact_in", "input_modifiers"}:
        if tokens[index - 1] == "::":
            return api
        if api == "can_interact_in" and tokens[index + 1:index + 2] == ["("]:
            return api
        if api == "input_modifiers" and tokens[index + 1:index + 3] == ["(", ")"]:
            return api
    return None


def check_implicit_primary(sources: Mapping[Path, str], errors: list[str]) -> None:
    markers = ("can_interact_in", "input_modifiers")
    for path, line, api in production_rust_violations(sources, implicit_primary_call, markers=markers):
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


GPU_DESCRIPTOR_CREATORS = {
    "create_command_encoder": "CommandEncoderDescriptor",
    "begin_render_pass": "RenderPassDescriptor",
    "create_buffer": "BufferDescriptor",
    "create_buffer_init": "BufferInitDescriptor",
    "create_texture": "TextureDescriptor",
    "create_texture_with_data": "TextureDescriptor",
    "create_view": "TextureViewDescriptor",
    "create_sampler": "SamplerDescriptor",
    "create_bind_group": "BindGroupDescriptor",
    "create_bind_group_layout": "BindGroupLayoutDescriptor",
    "create_pipeline_layout": "PipelineLayoutDescriptor",
    "create_render_pipeline": "RenderPipelineDescriptor",
    "create_shader_module": "ShaderModuleDescriptor",
}
GPU_DESCRIPTORS = frozenset(GPU_DESCRIPTOR_CREATORS.values())
GPU_LABEL = re.compile(r"fret\.[a-z0-9_]+(?:\.[a-z0-9_]+)+")
GPU_DEBUG_GROUP_GUARD_FILE = "crates/fret-wgpu/src/debug_labels.rs"
GPU_DEBUG_LABEL_DIRECTORIES = (
    "crates/fret-wgpu/src",
    "crates/fret-host/src",
    "bridges/fret-bevy/src",
    "crates/fret-host/examples/live_hud",
    "crates/fret-host/examples/phantom_hud",
    "crates/fret-host/examples/three_kingdoms_menu",
)


def _is_static_label_path(expression: list[str]) -> bool:
    if not expression:
        return False
    tokens = expression[1:] if expression[0] == "::" else expression
    if not tokens or len(tokens) % 2 == 0:
        return False
    for idx, token in enumerate(tokens):
        if idx % 2 == 0:
            if not token.isidentifier() or token in {"None", "true", "false"}:
                return False
        elif token != "::":
            return False
    return True


def _validate_match_label_expression(expression: list[str]) -> str | None:
    expr_groups = rust_groups(expression)
    body_start = None
    index = 1
    while index < len(expression):
        if expression[index] == "{" and index in expr_groups:
            body_start = index
            break
        index = expr_groups.get(index, index) + 1
    if body_start is None or expr_groups.get(body_start) != len(expression) - 1:
        return "use a static GPU label instead of a dynamic expression"
    arm_count = 0
    cursor = body_start + 1
    body_end = len(expression) - 1
    while cursor < body_end:
        arrow = None
        scan = cursor
        while scan < body_end:
            if expression[scan:scan + 2] == ["=", ">"]:
                arrow = scan
                break
            scan = expr_groups.get(scan, scan) + 1
        if arrow is None:
            return "use a static GPU label instead of a dynamic expression"
        arm_start = arrow + 2
        if arm_start < body_end and expression[arm_start] == "{" and arm_start in expr_groups:
            arm_end = expr_groups[arm_start]
            arm_expr = expression[arm_start + 1:arm_end]
            cursor = arm_end + 1
            if cursor < body_end and expression[cursor] == ",":
                cursor += 1
        else:
            arm_end = min(rust_decl_end(expression, expr_groups, arm_start, {",", "}"}), body_end)
            arm_expr = expression[arm_start:arm_end]
            cursor = arm_end + 1
        if problem := gpu_label_expression(arm_expr):
            return problem
        arm_count += 1
    if arm_count == 0:
        return "use a static GPU label instead of a dynamic expression"
    return None


def _validate_if_label_expression(expression: list[str]) -> str | None:
    expr_groups = rust_groups(expression)
    cursor = 0
    saw_else = False
    while cursor < len(expression):
        if expression[cursor] == "if":
            cursor += 1
            while cursor < len(expression) and expression[cursor] != "{":
                cursor = expr_groups.get(cursor, cursor) + 1
            if cursor >= len(expression) or cursor not in expr_groups:
                return "use a static GPU label instead of a dynamic expression"
            branch_end = expr_groups[cursor]
            if problem := gpu_label_expression(expression[cursor + 1:branch_end]):
                return problem
            cursor = branch_end + 1
            if cursor >= len(expression) or expression[cursor] != "else":
                return "use a static GPU label instead of a dynamic expression"
            cursor += 1
            if cursor < len(expression) and expression[cursor] == "if":
                continue
            if cursor >= len(expression) or expression[cursor] != "{" or cursor not in expr_groups:
                return "use a static GPU label instead of a dynamic expression"
            else_end = expr_groups[cursor]
            if problem := gpu_label_expression(expression[cursor + 1:else_end]):
                return problem
            cursor = else_end + 1
            saw_else = True
            break
        return "use a static GPU label instead of a dynamic expression"
    if not saw_else or cursor != len(expression):
        return "use a static GPU label instead of a dynamic expression"
    return None


def gpu_label_expression(expression: list[str]) -> str | None:
    if not expression:
        return "use a static GPU label instead of a dynamic expression"
    if any(left == "format" and right == "!" for left, right in zip(expression, expression[1:])):
        return "use a static GPU label instead of format!()"
    borrowed = False
    while True:
        if expression[:1] == ["&"]:
            borrowed = True
            expression = expression[1:]
            continue
        if expression[:1] == ["("] and expression[-1:] == [")"]:
            expr_groups = rust_groups(expression)
            if expr_groups.get(0) == len(expression) - 1:
                expression = expression[1:-1]
                continue
        break
    if not expression:
        return "use a static GPU label instead of a dynamic expression"
    if len(expression) == 1 and (label := rust_path_literal(expression[0])) is not None:
        if not GPU_LABEL.fullmatch(label):
            return f"noncanonical GPU label {label!r}"
        return None
    if _is_static_label_path(expression):
        if borrowed and not expression[-1].isupper():
            return "use a static GPU label instead of borrowing a local value"
        return None
    if expression[0] == "match":
        return _validate_match_label_expression(expression)
    if expression[0] == "if":
        return _validate_if_label_expression(expression)
    return "use a static GPU label instead of a dynamic expression"


def gpu_descriptor_label(tokens: list[str], groups: dict[int, int], index: int, end: int) -> str | None:
    name = tokens[index]
    path = index
    while path >= 2 and tokens[path - 1] == "::":
        path -= 2
    if tokens[path - 2:path] == ["-", ">"] or tokens[path - 1:path] == ["struct"]:
        return None
    field = index + 2
    while field < end:
        stop = min(rust_decl_end(tokens, groups, field, {",", "}"}), end)
        if tokens[field:field + 2] == ["label", ":"]:
            value = tokens[field + 2:stop]
            if value == ["None"]:
                return f"{name}: label: None requires an explicit static GPU label"
            if value[:2] == ["Some", "("] and value[-1:] == [")"]:
                args = value[2:-1]
                if args[-1:] == [","]:
                    args = args[:-1]
                if problem := gpu_label_expression(args):
                    return f"{name}: {problem}"
                return None
            return f"{name}: label must be Some(<static GPU label>)"
        if tokens[field:stop] == ["label"]:
            return f"{name}: label must be Some(<static GPU label>)"
        field = stop + 1
    return f"{name}: missing explicit GPU label"


def _strip_ref_tokens(value: list[str]) -> list[str]:
    while value:
        if value[0] == "&":
            value = value[1:]
            if value[:1] == ["mut"]:
                value = value[1:]
            continue
        if value[0] == "(" and value[-1] == ")":
            value_groups = rust_groups(value)
            if value_groups.get(0) == len(value) - 1:
                value = value[1:-1]
                continue
        break
    return value


def _is_direct_creator_default_arg(tokens: list[str], path_start: int) -> bool:
    # Walk back to the opening `(` of an enclosing call if directly inside its argument list.
    depth = 0
    scan = path_start - 1
    while scan >= 0:
        tok = tokens[scan]
        if tok in {")", "]", "}"}:
            depth += 1
        elif tok in {"(", "[", "{"}:
            if depth == 0:
                if tok == "(" and scan >= 2 and tokens[scan - 1] in GPU_DESCRIPTOR_CREATORS and tokens[scan - 2] in {".", "::"}:
                    return True
                return False
            depth -= 1
        elif tok == ";" and depth == 0:
            return False
        scan -= 1
    return False


def _local_default_descriptor_binding(
    tokens: list[str], groups: dict[int, int], call_index: int, var_name: str,
) -> bool:
    # Find the innermost enclosing `{` block for the creator call.
    block_starts: list[int] = []
    for open_idx, close_idx in groups.items():
        if tokens[open_idx] == "{" and open_idx < call_index < close_idx:
            block_starts.append(open_idx)
    if not block_starts:
        return False
    block_starts.sort()
    is_default = False
    for open_idx in block_starts:
        cursor = open_idx + 1
        while cursor < call_index:
            tok = tokens[cursor]
            if tok == "let":
                pat = cursor + 1
                if pat < call_index and tokens[pat] == "mut":
                    pat += 1
                if pat < call_index and tokens[pat] == var_name:
                    eq = rust_decl_end(tokens, groups, pat + 1, {"=", ";"})
                    if eq < call_index and tokens[eq] == "=":
                        stmt_end = min(rust_decl_end(tokens, groups, eq + 1, {";"}), call_index)
                        rhs = _strip_ref_tokens(tokens[eq + 1:stmt_end])
                        is_default = rhs[-5:] == ["Default", "::", "default", "(", ")"]
                        cursor = stmt_end + 1
                        continue
            elif tok == var_name and cursor + 1 < call_index:
                if tokens[cursor + 1] == "=" and (cursor == 0 or tokens[cursor - 1] not in {".", "::"}):
                    stmt_end = min(rust_decl_end(tokens, groups, cursor + 2, {";"}), call_index)
                    rhs = _strip_ref_tokens(tokens[cursor + 2:stmt_end])
                    is_default = rhs[-5:] == ["Default", "::", "default", "(", ")"]
                    cursor = stmt_end + 1
                    continue
                if tokens[cursor + 1:cursor + 4] == [".", "label", "="]:
                    stmt_end = min(rust_decl_end(tokens, groups, cursor + 4, {";"}), call_index)
                    rhs = tokens[cursor + 4:stmt_end]
                    if rhs[:2] == ["Some", "("] and rhs[-1:] == [")"]:
                        args = rhs[2:-1]
                        if args[-1:] == [","]:
                            args = args[:-1]
                        if gpu_label_expression(args) is None:
                            is_default = False
                    cursor = stmt_end + 1
                    continue
            if cursor in groups and groups[cursor] < call_index:
                cursor = groups[cursor] + 1
            else:
                cursor += 1
    return is_default


def gpu_debug_label_rule(_path: Path, tokens: list[str], groups: dict[int, int], index: int) -> str | None:
    name = tokens[index]
    if name in GPU_DESCRIPTORS and tokens[index + 1:index + 5] == ["::", "default", "(", ")"]:
        path = index
        while path >= 2 and tokens[path - 1] == "::":
            path -= 2
        if path > 0 and tokens[path - 1] == "..":
            return None
        if _is_direct_creator_default_arg(tokens, path):
            return None
        return f"{name}: default descriptor requires an explicit static GPU label"
    start = index + 1
    end = groups.get(start)
    if end is None:
        return None
    if name in GPU_DESCRIPTORS and tokens[start] == "{":
        return gpu_descriptor_label(tokens, groups, index, end)
    if tokens[start] != "(" or index == 0 or tokens[index - 1] not in {".", "::"}:
        return None
    if name not in GPU_DESCRIPTOR_CREATORS and name not in {
        "push_debug_group", "pop_debug_group", "insert_debug_marker",
    }:
        return None
    argument = start + 1
    if tokens[index - 1] == "::":
        argument = rust_decl_end(tokens, groups, argument, {",", ")"}) + 1
    if name in GPU_DESCRIPTOR_CREATORS:
        if name == "create_texture_with_data":
            argument = rust_decl_end(tokens, groups, argument, {",", ")"}) + 1
        stop = min(rust_decl_end(tokens, groups, argument, {",", ")"}), end)
        value = tokens[argument:stop]
        if value[-4:] == ["::", "default", "(", ")"] and (
            value[-5:-4] in (["Default"], [GPU_DESCRIPTOR_CREATORS[name]])
        ):
            return f"{name}: default descriptor requires an explicit static GPU label"
        stripped = _strip_ref_tokens(value)
        if len(stripped) == 1 and stripped[0].isidentifier():
            if _local_default_descriptor_binding(tokens, groups, index, stripped[0]):
                return f"{name}: default descriptor bound to '{stripped[0]}' requires an explicit static GPU label"
    if name in {"push_debug_group", "insert_debug_marker"}:
        args = tokens[argument:end]
        if args[-1:] == [","]:
            args = args[:-1]
        problem = gpu_label_expression(args)
        if problem:
            return f"{name}: {problem}"
        if name == "push_debug_group":
            return name
    if name == "pop_debug_group":
        return name
    return None


def check_gpu_debug_labels(root: Path, files: SourceFiles | None = None) -> list[str]:
    """Checks production GPU descriptors, capture markers, and debug group guard hygiene."""
    root = root.resolve()
    files = files or SourceFiles()
    sources = _SourceTree()
    for directory in GPU_DEBUG_LABEL_DIRECTORIES:
        sources.update(files.rust_sources(root / directory))

    def test_file(path: Path) -> bool:
        return path.name == "tests.rs" or any(
            part.startswith("test_support") for part in path.relative_to(root).parts
        )

    errors = []
    groups: dict[str, tuple[list[int], list[int]]] = {}
    markers = (*GPU_DESCRIPTORS, *GPU_DESCRIPTOR_CREATORS, "debug_group", "insert_debug_marker")
    for path, line, diagnostic in production_rust_violations(sources, gpu_debug_label_rule, test_file, markers=markers):
        relative = path.relative_to(root).as_posix()
        api, _, problem = diagnostic.partition(": ")
        if api in {"push_debug_group", "pop_debug_group"}:
            if relative == GPU_DEBUG_GROUP_GUARD_FILE:
                pushes, pops = groups.setdefault(relative, ([], []))
                (pushes if api == "push_debug_group" else pops).append(line)
                if not problem:
                    continue
            else:
                if problem:
                    errors.append(f"{relative}:{line}: {diagnostic}")
                errors.append(
                    f"{relative}:{line}: {api}: use EncoderDebugGroup or RenderPassDebugGroup instead of raw {api}"
                )
                continue
        errors.append(f"{relative}:{line}: {diagnostic}")
    for relative, (pushes, pops) in groups.items():
        if len(pushes) != len(pops):
            line = (pushes if len(pushes) > len(pops) else pops)[0]
            errors.append(f"{relative}:{line}: unbalanced push_debug_group/pop_debug_group; use a debug group guard")
    return errors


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


# A path attribute starts after '[' or a cfg_attr comma, possibly after a comment.
PATH_ATTRIBUTE = re.compile(r"(?:\[|,|\*/|\n)\s*(?:r#)?path\s*[=/]")
INCLUDE_MACRO = re.compile(r"include(?:_str|_bytes)?\s*[!/]")


def may_have_path_attribute(source: str) -> bool:
    return "path" in source and "#" in source and PATH_ATTRIBUTE.search(source) is not None


def package_path_inputs(
    path: Path, source: str, crate: Path, *, attributes_only: bool = False, target_root: bool = False,
) -> Iterator[tuple[int, Path, str | None]]:
    # A slash may start a comment separating the identifier and punctuation.
    if not may_have_path_attribute(source) and (attributes_only or not INCLUDE_MACRO.search(source)):
        return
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


def check_module_path_boundaries(errors: list[str], files: SourceFiles | None = None) -> None:
    files = files or SourceFiles()
    paths = sorted(files.walk(MODULE_PATH_ROOTS))
    packages = {}
    for path in paths:
        if path.name == "Cargo.toml" and "package" in (manifest := read_manifest(path)):
            packages[path.parent] = cargo_source_targets(path.parent, manifest)

    def owner(path: Path) -> Path | None:
        return next((parent for parent in (path, *path.parents) if parent in packages), None)

    pending = [(path, path in packages.get(owner(path), ()))
               for path in paths if path.suffix == ".rs" and may_have_path_attribute(files.read(path))]
    visited = set()
    for source, target_root in pending:
        key = (str(source.resolve()), target_root)
        if key in visited:
            continue
        visited.add(key)
        crate = owner(source)
        for line, base, literal in package_path_inputs(
            source, files.read(source), crate or ROOT, attributes_only=True, target_root=target_root,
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


def check_src_packaging(errors: list[str], files: SourceFiles | None = None) -> None:
    files = files or SourceFiles()
    for family in PUBLISHABLE_CRATE_ROOTS:
        for manifest in sorted((ROOT / family).glob("*/Cargo.toml")):
            package = read_manifest(manifest).get("package", {})
            if not package or package.get("publish", True) in (False, []):
                continue
            crate = manifest.parent.resolve()
            exclusions = package.get("exclude", [])
            includes = package.get("include", [])
            for source, text in sorted(files.rust_sources(crate / "src").items()):
                for line, base, relative in package_path_inputs(source, text, crate):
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
    for section, alias, spec in dependency_specs(manifest):
        package = spec.get("package", alias) if isinstance(spec, dict) else alias
        if package == "taffy":
            yield section, alias, spec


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
    sources: Mapping[Path, str],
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


def check_taffy_workspace(errors: list[str], files: SourceFiles | None = None) -> None:
    files = files or SourceFiles()
    core_manifest = ROOT / "crates" / "fret-core" / "Cargo.toml"
    sources, other_manifests = _SourceTree(), {}
    for path in files.walk(TAFFY_SCAN_ROOTS):
        if path.suffix == ".rs":
            sources[path] = files.read(path)
        elif path.name == "Cargo.toml" and path != core_manifest:
            other_manifests[path.relative_to(ROOT).as_posix()] = read_manifest(path)
    check_taffy_encapsulation(
        read_manifest(ROOT / "Cargo.toml"), sources, errors,
        core_manifest=read_manifest(core_manifest), other_manifests=other_manifests,
    )


LEGACY_SCAN_SUFFIXES = {
    ".c", ".cpp", ".fret", ".h", ".hpp", ".html", ".js", ".json", ".md", ".mjs",
    ".py", ".rs", ".scm", ".sh", ".toml", ".ts",
}


def collect_legacy_sources(files: SourceFiles | None = None) -> dict[Path, str]:
    files = files or SourceFiles()
    excluded = {
        (ROOT / "tools" / "check_boundaries.py").resolve(),
        (ROOT / "tools" / "test_check_boundaries.py").resolve(),
    }
    return {
        path: files.read(path, errors="ignore")
        for path in files.walk(LEGACY_SOURCE_ROOTS)
        if path.suffix in LEGACY_SCAN_SUFFIXES and path.resolve() not in excluded
    }


def in_extern_block(tokens: list[str], groups: dict[int, int], index: int) -> bool:
    return any(body < index < end and tokens[body] == "{" and (
        tokens[body - 1:body] == ["extern"]
        or tokens[body - 2:body - 1] == ["extern"] and tokens[body - 1].startswith(('"', 'r"', "r#"))
    ) for body, end in groups.items())


def _is_macro_export_attr(attr: list[str]) -> bool:
    if not attr:
        return False
    if attr[0] == "macro_export":
        return len(attr) == 1 or (len(attr) >= 3 and attr[1] == "(" and attr[-1] == ")")
    if len(attr) >= 4 and attr[:2] == ["cfg_attr", "("] and attr[-1] == ")":
        depth = 0
        parts: list[list[str]] = []
        start = 2
        for idx in range(2, len(attr) - 1):
            tok = attr[idx]
            if tok == "," and depth == 0:
                parts.append(attr[start:idx])
                start = idx + 1
            elif tok in {"(", "[", "{"}:
                depth += 1
            elif tok in {")", "]", "}"}:
                depth -= 1
        if start < len(attr) - 1:
            parts.append(attr[start:-1])
        if len(parts) >= 2 and production_cfg(parts[0]) is not False:
            return any(_is_macro_export_attr(part) for part in parts[1:])
    return False


def _has_macro_export_attr(tokens: list[str], groups: dict[int, int], index: int) -> bool:
    bracket_starts = {end: start for start, end in groups.items() if tokens[start] == "["}
    attr_end = index - 1
    while attr_end >= 0 and tokens[attr_end] == "]":
        start = bracket_starts.get(attr_end)
        if start is None or start == 0 or tokens[start - 1] != "#":
            break
        if _is_macro_export_attr(tokens[start + 1:attr_end]):
            return True
        attr_end = start - 2
    return False


def _legacy_name(name: str) -> bool:
    return name in {"legacy", "LEGACY"} or name.startswith(("legacy_", "LEGACY_"))


def legacy_rust_symbol(path: Path, tokens: list[str], groups: dict[int, int], index: int) -> str | None:
    kind = tokens[index]
    name = tokens[index + 1] if index + 1 < len(tokens) else ""
    if kind == "pub":
        head = groups.get(index + 1, index + 1) + 1 if name == "(" else index + 1
        while tokens[head:head + 1] in (["unsafe"], ["auto"]):
            head += 1
        if head >= len(tokens):
            return None
        kind = tokens[head]
        if kind == "use":
            end = rust_decl_end(tokens, groups, head + 1, {";"})
            names = [alias for alias, _ in _collect_use_bindings(tokens, groups, head + 1, end)
                     if _legacy_name(alias)]
            return f"public re-export {', '.join(names)}" if names else None
        if _legacy_name(kind) and tokens[head + 1:head + 2] == [":"]:
            return f"public field {kind}"
        name = tokens[head + 1] if head + 1 < len(tokens) else ""
        if _legacy_name(name) and kind in {"enum", "macro", "struct", "trait", "type", "union"}:
            if kind == "type" and in_extern_block(tokens, groups, index):
                return None
            return f"public {kind} {name}"
    elif (kind == "macro_rules" and name == "!" and index + 2 < len(tokens)
          and _legacy_name(tokens[index + 2])
          and _has_macro_export_attr(tokens, groups, index)):
        return f"exported macro {tokens[index + 2]}"
    elif kind == "fn" and _legacy_name(name):
        # OpenType's legacy 'kern' table is distinct from GPOS kerning.
        if (name == "legacy_kern_is_zero"
                and path == ROOT / "crates/fret-core/src/text/cache/numeric/font_proof.rs"
                and tokens[index - 1:index] not in (["pub"], [")"])):
            return None
        if in_extern_block(tokens, groups, index):
            return None  # A foreign ABI declaration uses the provider's symbol name.
        return f"fn {name}"
    elif kind in {"struct", "enum"} and name.startswith("Legacy"):
        return f"{kind} {name}"
    elif kind in {"static", "const"}:
        if (kind, tokens[index - 1] if index else "") in {("static", "'"), ("const", "*")}:
            return None
        if kind == "static" and name == "mut" and index + 2 < len(tokens):
            name = tokens[index + 2]
        if _legacy_name(name) and not in_extern_block(tokens, groups, index):
            public = name.startswith("legacy_") and tokens[index - 1:index] in (["pub"], [")"])
            return f"{'public ' if public else ''}{kind} {name}"

    if kind == "mod" and name.startswith("legacy"):
        return f"mod {name}"
    return None


def check_legacy_rust_symbols(sources: Mapping[Path, str], errors: list[str]) -> None:
    production_sources = _SourceTree()
    for path, source in sources.items():
        if path.suffix == ".rs" and path.is_relative_to(ROOT):
            parts = path.relative_to(ROOT).parts
            if ((len(parts) >= 4 and parts[0] in {"crates", "kits", "platform"} and parts[2] == "src")
                    or parts[:2] == ("fuzz", "src")):
                production_sources[path] = source
    for path, line, symbol in production_rust_violations(
        production_sources, legacy_rust_symbol, markers=("legacy", "Legacy", "LEGACY"),
    ):
        errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: pre-release legacy Rust symbol {symbol}")


DUAL_TRACK_IME_NAMES = frozenset({
    "SessionDocRevision", "CustomImeSnapshot", "take_custom_ime_discard",
    "custom_tsf_input", "reconcile_custom", "commit_custom_imm32",
    "WindowsImeInput", "WindowsEdit", "TsfDocument", "TsfEdit",
    "TextInputCommitReceipt", "ExpectedCommit", "ExpectedDelete", "Reconciliation",
    "restored_tsf_baseline", "EditReceipt", "ITextStoreACP", "rebase_typing", "has_linked_targets",
})
BUILTIN_IME_APIS = frozenset({
    "text_edit", "replace_text_in_range_utf16", "replace_and_select_utf16", "discard_text_preedit",
    "set_marked_text_utf16", "replace_and_select_ime_utf16", "set_text_selection_utf16",
    "resume_text_ime", "delete_surrounding_ime", "finish_ime_key_sequence", "commit_ime_text",
})


def _builtin_ime_call(tokens: list[str], groups: dict[int, int], index: int) -> bool:
    if tokens[index - 1:index] not in (["."], ["::"]):
        return False
    end = index + 1
    if tokens[end:end + 2] == ["::", "<"]:
        end = rust_decl_end(tokens, groups, end + 2, {">"}) + 1
    # Only unwrap grouping parentheses around a qualified function path.
    # A method's name can also denote a field or a function value.
    if tokens[index - 1] == "::":
        end = _after_grouping_parens(tokens, groups, end - 1) + 1
    return tokens[end:end + 1] == ["("]


def check_host_ime_sources(sources: Mapping[Path, str], errors: list[str]) -> None:
    shell = ROOT / "crates/fret-host/src/shell"
    ime = shell / "window/ime"

    def rule(path, tokens, groups, index):
        name = tokens[index]
        # The walker consumes module declarations as a unit, including visibility.
        head = index
        if name == "pub":
            head += 1
            if tokens[head:head + 1] == ["("]:
                head = groups.get(head, head) + 1
        if tokens[head:head + 1] == ["mod"] and head + 1 < len(tokens):
            name = tokens[head + 1]
        if name in DUAL_TRACK_IME_NAMES and (path in ime_files or (
                path in other_platform_files and name not in {"EditReceipt", "Reconciliation"})):
            return f"dual-track IME identifier {name}"
        if (name in BUILTIN_IME_APIS and path != ime / "builtin.rs"
                and (path == ime.with_suffix(".rs") or path.is_relative_to(ime))
                and _builtin_ime_call(tokens, groups, index)):
            return f"route {name} through the builtin text target in builtin.rs"
        return None

    files = _SourceTree()
    ime_files = set()
    other_platform_files = set()
    for path, source in sources.items():
        if path.suffix != ".rs" or not path.is_relative_to(ROOT):
            continue
        relative = path.relative_to(ROOT).as_posix()
        # Retain parent modules so the walker can identify test-only children.
        if relative.startswith(("crates/fret-host/src/", "crates/fret-core/src/",
                                "kits/fret-editor/src/", "kits/fret-rich-editor/src/", "platform/fret-platform-")):
            files[path] = source
            if relative in {
                "crates/fret-host/src/shell/mod.rs", "crates/fret-host/src/text_surface.rs",
                "kits/fret-editor/src/target.rs",
            } or relative.startswith((
                "kits/fret-rich-editor/src/", "crates/fret-core/src/text/", "crates/fret-host/src/shell/driver/",
                "crates/fret-host/src/shell/window/ime",
                "platform/fret-platform-macos/src/", "platform/fret-platform-linux/src/",
            )) or (relative.startswith("platform/fret-platform-windows/src/")
                   and relative != "platform/fret-platform-windows/src/fs.rs"):
                ime_files.add(path)
            elif relative.startswith("platform/fret-platform-"):
                other_platform_files.add(path)
    markers = tuple(DUAL_TRACK_IME_NAMES | BUILTIN_IME_APIS)
    for path, line, issue in production_rust_violations(files, rule, markers=markers):
        errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: {issue}")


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
    compiler = ROOT / "crates" / "fret-compiler" / "src"
    emitters = (compiler / "emit", compiler / "hir_emit")
    canonical = [token for token, _ in rust_tokens(sources.get(loader / "src" / "expr_dag.rs", ""))]
    mode_names = OTHER_OPERATOR_MODES | {
        name for token, name in zip(canonical, canonical[1:])
        if token == "const" and name.startswith(OPERATOR_MODE_PREFIXES)
    }
    for path, source in sorted(sources.items()):
        if path.suffix != ".rs" or path.is_relative_to(loader):
            continue
        in_emit = path == compiler / "hir" / "lower.rs" or any(
            path == emit.with_suffix(".rs") or path.is_relative_to(emit) for emit in emitters
        )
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


def check_compiler_type_labels(sources: Mapping[Path, str], errors: list[str]) -> None:
    """Keep type projection on structured semantic types, never display labels."""
    base = ROOT / "crates/fret-compiler/src"
    forbidden = {"resolve_label_ty", "resolve_label_sema_ty", "split_top_level_label"}
    prefixes = {"List<", "KeyedTable<", "Option<", "VirtualAdapter<", "VirtualCell<", "(", "{"}
    suffixes = {"?", ">", ")", "}", ">?"}
    checks = {"strip_prefix": prefixes, "starts_with": prefixes,
              "strip_suffix": suffixes, "ends_with": suffixes}
    for path, source in sources.items():
        relative = path.relative_to(base)
        if Path(relative.parts[0]).stem not in {"hir_emit", "public_interface", "emit", "model"}:
            continue
        if not any(name in source for name in forbidden | checks.keys()):
            continue
        tokens = list(rust_tokens(source))
        for index, (token, offset) in enumerate(tokens):
            if token in checks:
                args = [t for t, _ in tokens[index + 1:index + 3]]
                if len(args) != 2 or args[0] != "(":
                    continue
                literal = args[1]
                if literal.startswith('r') and '"' in literal:
                    value = literal[literal.index('"') + 1:literal.rindex('"')]
                elif literal.startswith(("'", '"')):
                    value = literal[1:-1]
                else:
                    continue
                if value not in checks[token]:
                    continue
                token = f"{token}({literal})"
            elif token not in forbidden:
                continue
            line = source.count("\n", 0, offset) + 1
            errors.append(f"{path.relative_to(ROOT)}:{line}: type reconstruction from display label: {token}")


def check_compiler_cst(sources: Mapping[Path, str], errors: list[str]) -> None:
    """G02 confines parser trees to the two frontend adapters."""
    base = ROOT / "crates/fret-compiler/src"
    layers = {"hir", "sema", "query", "hir_emit", "hir_lint", "model", "public_interface", "emit"}
    forbidden = {"SyntaxNode", "SyntaxKind", "GreenNode", "GreenToken"}
    for path, source in sources.items():
        relative = path.relative_to(base)
        if relative.as_posix() in {"hir/lower.rs", "query/frontend.rs"}:
            continue
        if Path(relative.parts[0]).stem not in layers:
            continue
        if not any(word in source for word in forbidden | {"fret_syntax"}):
            continue
        tokens = list(rust_tokens(source))
        for index, (token, offset) in enumerate(tokens):
            if token == "fret_syntax" and [t for t, _ in tokens[index+1:index+3]] == ["::", "ast"]:
                token = "fret_syntax::ast"
            elif token not in forbidden:
                continue
            line = source.count("\n", 0, offset) + 1
            errors.append(f"{path.relative_to(ROOT)}:{line}: G02 compiler CST leak: {token}")


EDITOR_CONTRACTS = {
    "TextInputTarget": "trait", "TextA11ySource": "trait", "EditorPaintContext": "struct",
    "ShapedParagraph": "struct", "TextEditReceipt": "struct",
}


def check_editor_contracts(sources: Mapping[Path, str], errors: list[str]) -> None:
    def declaration(_path, tokens, _groups, index):
        if index + 2 < len(tokens) and tokens[index] == "pub":
            kind, name = tokens[index + 1:index + 3]
            if EDITOR_CONTRACTS.get(name) == kind:
                return name
        return None

    core = ROOT / "crates/fret-core/src"
    pending = [core / "lib.rs"]
    reached = set()
    found = set()
    while pending:
        path = pending.pop()
        if path in reached or path not in sources:
            continue
        reached.add(path)
        declarations, edges = scan_production_rust_file(path, sources[path], sources, declaration)
        pending.extend(child for child, test_only in edges if not test_only)
        for line, name in declarations:
            if name in found:
                errors.append(f"{path.relative_to(ROOT)}:{line}: duplicate editor contract {name}")
            found.add(name)
    missing = set(EDITOR_CONTRACTS) - found
    if missing:
        errors.append(f"fret-core: missing editor contracts {sorted(missing)}")

    others = {path: source for path, source in sources.items()
              if not path.is_relative_to(core) and "src" in path.parts
              and not {"repo-ref", "tests", "target"}.intersection(path.relative_to(ROOT).parts)}
    for path, line, name in production_rust_violations(others, declaration, markers=tuple(EDITOR_CONTRACTS)):
        errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: {name} must be owned by fret-core")


def check_node_lifecycle(sources: Mapping[Path, str], errors: list[str]) -> None:
    """Keep reload code on the same sidecar transitions as cold mounts."""
    root = ROOT / "crates/fret-data/src/runtime/mount"
    bypass = {
        "remove_node_tables", "retain_node_tables", "remove_row_events", "add_row_events",
        "unlink_nodes", "link_nodes", "remove_scoped_control", "retire_control_nodes",
        "renew_row_events", "record_loop_reorder", "remove_nodes", "add_nodes",
        "remove_node", "retire_node", "recycle_keyed_row", "clear_index", "clear_control_nodes",
    }

    def lifecycle_rule(reload: bool) -> RustSourceRule:
        impl_end = method_end = -1
        method = ""
        destructured = False

        def check(_path: Path, tokens: list[str], groups: dict[int, int], i: int) -> str | None:
            nonlocal impl_end, method_end, method, destructured
            token = tokens[i]
            if reload and token in bypass and tokens[i + 1:i + 2] == ["("]:
                return f"{token} bypasses NodeLifecycle"
            if token == "impl" and tokens[i + 1:i + 3] == ["NodeLifecycle", "{"]:
                impl_end = groups.get(i + 2, -1)
            if i == method_end and not destructured:
                return f"NodeLifecycle::{method} must destructure Self exhaustively"
            if method_end < i < impl_end and token == "fn":
                body = rust_decl_end(tokens, groups, i + 1, {"{", ";"})
                if body in groups and "self" in tokens[i + 2:body]:
                    method, method_end, destructured = tokens[i + 1], groups[body], False
            if token != "NodeLifecycle" and not (token == "Self" and i < impl_end):
                return None
            if i + 1 not in groups or tokens[i + 1] != "{" or (i and tokens[i - 1] in {"struct", "impl"}):
                return None
            end = groups[i + 1]
            if i < method_end and tokens[i - 1] == "let" and tokens[end + 1:end + 4] == ["=", "self", ";"]:
                destructured = True
            # A nested field pattern may have its own independent rest pattern.
            j = i + 2
            while j < end:
                if tokens[j - 1] in {"{", ","} and tokens[j:j + 2] == [".", "."]:
                    return "destructure NodeLifecycle exhaustively without .."
                j = groups.get(j, j) + 1
            return None

        return check

    for path, source in sources.items():
        if not path.is_relative_to(root) or path.suffix != ".rs" or path.name == "tests.rs":
            continue
        rule = lifecycle_rule(path.is_relative_to(root / "reload"))
        violations, _ = scan_production_rust_file(path, source, sources, rule)
        for line, message in violations:
            errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: {message}")


def after_generic_args(tokens: list[str], groups: dict[int, int], start: int) -> int:
    """Skip a Rust generic parameter or argument list, including function bounds."""
    depth = 0
    for i in ungrouped_indices(groups, start, len(tokens)):
        if tokens[i] == "<":
            depth += 1
        elif tokens[i] == ">" and tokens[i - 1] != "-":
            depth -= 1
            if not depth:
                return i + 1
    return len(tokens)


def mount_impl_owner(tokens: list[str], groups: dict[int, int], i: int) -> tuple[int, bool] | None:
    """Find the impl body and its self type, ignoring trait arguments and where bounds."""
    # Exclude argument and return-position impl Trait inside an enclosing impl.
    if i and tokens[i - 1] not in {";", "{", "}", "]", "unsafe", "default", "const"}:
        return None
    start = i + 1
    if tokens[start:start + 1] == ["<"]:
        start = after_generic_args(tokens, groups, start)
    end = rust_decl_end(tokens, groups, start, {"for", "where", "{", ";"})
    if tokens[end:end + 1] == ["for"]:
        start = end + 1
        end = rust_decl_end(tokens, groups, start, {"where", "{", ";"})
    body = rust_decl_end(tokens, groups, end, {"{", ";"})
    if body not in groups:
        return None
    # Walk qualified paths without treating Wrapper<MountedBundle> as the owner.
    while groups.get(start) == end - 1 and tokens[start] == "(":
        start, end = start + 1, end - 1
    if tokens[start:start + 1] == ["::"]:
        start += 1
    while start + 1 < end and tokens[start + 1] == "::":
        start += 2
    return body, start < end and tokens[start] == "MountedBundle"


def whole_receiver(tokens: list[str], groups: dict[int, int], start: int, end: int) -> bool:
    """Strip grouping and reborrows, leaving field and index projections intact."""
    while start < end:
        if tokens[start] == "(" and groups.get(start) == end - 1:
            start, end = start + 1, end - 1
        elif tokens[start] == "&":
            start += 1
            if start < end and tokens[start] == "mut":
                start += 1
        elif tokens[start] == "*":
            start += 1
        else:
            break
    return tokens[start:end] == ["self"]


def mount_replacement_rule() -> RustSourceRule:
    owners: list[tuple[int, bool]] = []

    def check(_path: Path, tokens: list[str], groups: dict[int, int], i: int) -> str | None:
        token = tokens[i]
        while owners and i >= owners[-1][0]:
            owners.pop()
        if token == "impl":
            owner = mount_impl_owner(tokens, groups, i)
            if owner is not None:
                body, mounted = owner
                owners.append((groups[body], mounted))
        if not owners or not owners[-1][1]:
            return None
        if token == "*":
            # Allow (*self).field and *self.field, and distinguish = from == and =>.
            end = groups.get(i + 1, i + 1) + 1
            if not whole_receiver(tokens, groups, i + 1, end):
                return None
            end = _after_grouping_parens(tokens, groups, end - 1) + 1
            if tokens[end:end + 1] != ["="] or tokens[end + 1:end + 2] in (["="], [">"]):
                return None
        elif token in {"replace", "swap", "take"} and tokens[i - 1] not in {".", "fn"}:
            opening = i + 1
            if tokens[opening:opening + 2] == ["::", "<"]:
                opening = after_generic_args(tokens, groups, opening + 1)
            if opening not in groups or tokens[opening] != "(":
                return None
            if not any(whole_receiver(tokens, groups, start, end)
                       for start, end in fret_arguments(tokens, groups, opening)):
                return None
        else:
            return None
        return "do not overwrite the entire MountedBundle receiver"

    return check


def check_mounted_bundle(sources: Mapping[Path, str], errors: list[str]) -> None:
    """Preserve mount identity and confine the retired name to its temporary exceptions."""
    data = ROOT / "crates/fret-data/src"
    exceptions = {
        "crates/fret-data/src/patch/reconcile.rs": "pub type MountedBlueprint = MountedBundle;",
        "crates/fret-data/src/patch/mod.rs": "pub use reconcile::MountedBlueprint;",
    }
    consumers = {
        "crates/fret-a11y/tests/suite/base_controls.rs",
        "crates/fret-a11y/tests/suite/live_controls.rs",
    }
    for path, source in sources.items():
        if path.suffix != ".rs":
            continue
        if path.is_relative_to(data) and "MountedBundle" in source:
            violations, _ = scan_production_rust_file(path, source, sources, mount_replacement_rule())
            for line, message in violations:
                errors.append(f"{path.relative_to(ROOT).as_posix()}:{line}: {message}")
        if "MountedBlueprint" not in source:
            continue
        name = path.relative_to(ROOT).as_posix()
        allowed = exceptions.get(name)
        previous = None
        for token, offset in rust_tokens(source, include_docs=True):
            # Include rustdoc references and Rust literals used to generate binding code.
            if "MountedBlueprint" in token and (match := re.search(r"\bMountedBlueprint\b", token)):
                line = source.count("\n", 0, offset + match.start()) + 1
                if previous == "struct" and token == "MountedBlueprint":
                    errors.append(f"{name}:{line}: struct MountedBlueprint must not be restored")
                elif allowed and source.splitlines()[line - 1].strip() == allowed:
                    allowed = None
                elif name not in consumers:
                    errors.append(f"{name}:{line}: use MountedBundle instead of MountedBlueprint")
            previous = token


def check_rust_sources(files: SourceFiles, errors: list[str]) -> None:
    check_mounted_bundle({path: files.read(path) for path in files.walk((".",)) if path.suffix == ".rs"}, errors)
    check_node_lifecycle(files.rust_sources(ROOT / "crates/fret-data/src/runtime/mount"), errors)
    check_editor_contracts({**files.rust_sources(ROOT / "crates"), **files.rust_sources(ROOT / "kits")}, errors)
    compiler_sources = files.rust_sources(ROOT / "crates/fret-compiler/src")
    check_compiler_cst(compiler_sources, errors)
    check_compiler_type_labels(compiler_sources, errors)
    errors.extend(check_gpu_debug_labels(ROOT, files))
    host_sources = files.rust_sources(ROOT / "crates/fret-host/src")
    platform_sources = {}
    for directory in sorted((ROOT / "platform").glob("*/src")):
        platform_sources.update(files.rust_sources(directory))
    check_host_sources(host_sources, errors)
    check_host_concurrency_hygiene({**host_sources, **platform_sources}, errors)
    check_platform_public_os_types(platform_sources, errors)
    base_sources = files.rust_sources(ROOT / "crates/fret-base/src")
    check_base_seat_hygiene(base_sources, errors)
    controls = base_sources.copy()
    for directory in (ROOT / "kits").glob("*/src"):
        controls.update(files.rust_sources(directory))
    check_implicit_primary(controls, errors)
    check_src_packaging(errors, files)
    check_module_path_boundaries(errors, files)
    check_base_floating(base_sources, errors)


SHADER_EXTENSIONS = (".wgsl", ".wesl")


def collect_shader_paths() -> set[str]:
    wgpu_root = ROOT / "crates" / "fret-wgpu"
    return {
        path.relative_to(wgpu_root).as_posix()
        for extension in SHADER_EXTENSIONS
        for path in wgpu_root.rglob(f"*{extension}")
    }


def main() -> int:
    cargo = CargoQueries()
    files = SourceFiles()
    errors: list[str] = []
    requirements = []
    metadata_cache: dict[str, dict] = {}
    failed_manifests: set[str] = set()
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
                    "fret-editor",
                    "fret-rich-doc",
                    "fret-editor-core",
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
            requirements.append(check_workspace(cargo, manifest, allowed, errors, files, metadata_cache))
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            failed_manifests.add(manifest)
            errors.append(f"{manifest}: could not check workspace dependencies: {error}")

    check_dependency_versions(requirements, errors)
    try:
        check_grammar_binding(errors)
    except (OSError, ValueError) as error:
        errors.append(f"tree-sitter-fret: {error}")
    check_editor_isolation(cargo, errors)
    check_compiler_leakage(cargo, errors)
    check_cpu_host(cargo, errors)
    check_rust_sources(files, errors)
    check_taffy_workspace(errors, files)
    check_official_library_facades(errors)
    check_official_library_externs(errors)
    legacy_sources = collect_legacy_sources(files)
    check_official_registry_sources(legacy_sources, errors)
    check_user_facing_naming(legacy_sources, errors)
    check_hardened_seams(legacy_sources, errors)
    check_public_structs(legacy_sources, errors, check_stale=True)
    check_public_dependency_types(legacy_sources, errors)
    check_legacy_rust_symbols(legacy_sources, errors)
    check_host_ime_sources(legacy_sources, errors)
    check_compiled_abi_sources(legacy_sources, errors)
    check_publishable_missing_docs(
        cargo, files, errors, metadata_cache=metadata_cache, failed_manifests=failed_manifests,
    )

    # Enforce explicit allowlisted built-in WGSL manifest in fret-wgpu (ADR-0002 / ADR-0022)
    actual_wgsl = collect_shader_paths()
    unregistered_wgsl = sorted(actual_wgsl - BUILTIN_WGSL_MANIFEST)
    missing_wgsl = sorted(BUILTIN_WGSL_MANIFEST - actual_wgsl)
    wgsl_status = "OK" if not unregistered_wgsl and not missing_wgsl else "FAILED"
    print(f"  {'WGSL manifest':16s}  {len(actual_wgsl):2d} files [{wgsl_status}]")
    for extension in SHADER_EXTENSIONS:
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
