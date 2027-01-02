#!/usr/bin/env python3
"""Verify a built Fret Pages site using only the Python standard library."""

from __future__ import annotations

import argparse
import gzip
import json
import posixpath
import re
import sys
from html import unescape
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlsplit

from build_site import DEMOS, DOC_SECTIONS, SKILL_DOC_MAP
from highlight import SCOPES
from render_docs import Document, PRIMARY_LINKS

README = Path(__file__).resolve().parent.parent / "README.md"
CORE_DOCS = (
    "docs/architecture.md",
    "docs/contracts.md",
    "docs/fret-language-spec.md",
    "docs/fret-pkg-abi-spec.md",
    "docs/ebnf-quickref.md",
)
STORIES = {
    "app": "App", "adaptive_workspace": "App", "studio": "Studio", "game_hud": "Game & HUD",
    "primitives": "Rendering & Motion", "scroll_motion": "Rendering & Motion",
    "localization_rtl": "Localization",
}
SHOWCASES = {
    "water_tracker": "https://x.com/AadiChowdhury7/status/2134355586468684206",
    "streaming_ui": "https://openai.com/index/how-we-built-intelligent-ui/",
}
NATIVE_DEMOS = {"enterprise_dashboard"}
WEB_NATIVE_COMMANDS = {
    "liquid-glass": "cargo run -p fret-host --example liquid_glass",
    "table": "cargo run -p fret-host --example table_showcase",
    "dopesheet": "cargo run -p fret-host --example dopesheet_editor",
    "water_tracker": "cargo run -p fret-host --example water_tracker",
    "node-graph": "cargo run -p fret-host --example node_graph",
    "rich-editor": "cargo run -p fret-host --example rich_document",
    "studio": "cargo run -p fret-host --features dev --example editor",
    "three-kingdoms": "cargo run -p fret-host --example three_kingdoms_menu",
    "streaming_ui": "cargo run -p fret-host --example streaming_ui",
    "phantom-hud": "cargo run -p fret-host --example phantom_hud",
    "sandbox": "cargo run -p fret-wgpu --example embedded_3d_sandbox",
    "gallery": "cargo run -p fret-host --features dev --example gallery",
}
STARTERS = {
    "hello_counter": "cargo run -p fret --example hello_counter --features base,source,host",
    "settings-starter": "cargo run --manifest-path examples/settings-starter/Cargo.toml",
    "editor": "cargo run -p fret-host --features dev --example editor",
    "live_hud": "cargo run -p fret-host --features dev --example live_hud",
}
REQUIRED_FILES = (
    "index.html",
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "components/index.html",
    "components/components.js",
    "components/components.css",
    "components/catalog.js",
    "components/api-reference.json",
    "components/snippets.json",
    "demos/index.html",
    "demos/liquid-glass/index.html",
    "demos/liquid-glass/liquid-glass.js",
    "demos/liquid-glass/liquid-glass.css",
    "media/liquid_glass_showcase.png",
    "demos/sandbox/index.html",
    "demos/playground/index.html",
    "demos/gallery/index.html",
    "demos/phantom-hud/index.html",
    "demos/three-kingdoms/index.html",
    "demos/studio/index.html",
    "assets/studio-input.js",
    "demos/code-ide/index.html",
    "demos/code-ide/code-ide.js",
    "demos/code-ide/code-ide.css",
    "demos/table/index.html",
    "demos/table/table.js",
    "demos/table/table.css",
    "demos/dopesheet/index.html",
    "demos/dopesheet/dopesheet.js",
    "demos/dopesheet/dopesheet.css",
    "demos/node-graph/index.html",
    "demos/node-graph/node-graph.js",
    "demos/node-graph/node-graph.css",
    "demos/rich-editor/index.html",
    "demos/rich-editor/rich-editor.js",
    "demos/rich-editor/rich-editor.css",
    "media/rich_document_showcase.png",
    "demos/water-tracker/index.html",
    "demos/water-tracker/water-tracker.js",
    "demos/water-tracker/scene.fret",
    "demos/streaming-ui/index.html",
    "demos/streaming-ui/streaming-ui.js",
    "demos/streaming-ui/compiler.js",
    "demos/streaming-ui/relocation.fret",
    "assets/flagship.css",
    "assets/flagship.js",
    "assets/showcase.js",
    "assets/demos-hub.js",
    "assets/style.css",
    "assets/fret-icon.svg",
    "assets/fret-mono.svg",
    "assets/favicon.svg",
    "assets/site-build.js",
    "assets/fonts/InterVariable.ttf",
    "assets/fonts/JetBrainsMonoVariable.ttf",
    "assets/fonts/LICENSE-Inter.txt",
    "assets/fonts/LICENSE-JetBrainsMono.txt",
    "media/dual-dark.png",
    "media/enterprise_dashboard_showcase.png",
    "media/node_graph_showcase.png",
    "media/code_ide_showcase.png",
    "media/table_showcase.png",
    "media/dopesheet_showcase.png",
    "media/phantom_hud_showcase.gif",
    "media/studio_workbench_showcase.gif",
    "media/three_kingdoms_showcase.gif",
    "demos/sandbox/embedded_3d_sandbox_gamepad.mjs",
    "demos/sandbox/sandbox_hud.fret",
    "demos/sandbox/hud_glow.wgsl",
    "demos/sandbox/hud_particles.wgsl",
    "demos/sandbox/NotoSansHebrew.ttf",
    "demos/sandbox/NotoSansHebrew-OFL.txt",
    "demos/playground/presets/game-hud.fret",
    "demos/playground/presets/focus-draft.fret",
    "demos/playground/presets/backdrop-blur.fret",
    "demos/playground/presets/dual-skin.fret",
    "demos/playground/presets/nova-themes.fret",
    "demos/playground/presets/virtual-list.fret",
    "docs/authoring/best-practices.md",
    "docs/authoring/recipes.md",
    "docs/index.html",
    "docs/search-index.json",
    "assets/docs.css",
    "assets/docs.js",
    "demos/playground/editor.js",
    "assets/player.css",
    "assets/player.js",
    "assets/stories.js",
    "demos/playground/playground.js",
    "demos/gallery/gallery.js",
    "demos/gallery/manifest.json",
    "demos/gallery/host.rs",
    "demos/gallery/story.toml",
    "demos/gallery/stories/locales/en.ftl",
    *(f"demos/gallery/stories/{story}.fret" for story in STORIES),
    *(f"demos/gallery/previews/{story}.png" for story in STORIES),
    *(f"media/{name}_showcase.png" for name in SHOWCASES),
    "assets/sandbox-preview.png",
    "demos/phantom-hud/phantom_hud.fret",
    "demos/three-kingdoms/three_kingdoms_menu.fret",
    "demos/three-kingdoms/fonts/NotoSansSC-Menu.ttf",
    "demos/three-kingdoms/fonts/OFL.txt",
    *CORE_DOCS,
    "llms.txt",
    "llms-full.txt",
)

# Gzip byte ceilings for the optimized release binaries, allowing roughly 6-10%
# growth over the measured @fret(1) v1 post-Plan-86 baseline
# (fret_web_player: 5,856,778 B;
# phantom_hud_web: 5,063,850 B; three_kingdoms_web: 5,119,505 B).
# Sandbox, Playground and the game demos include the source compiler. Playground
# also serves the Gallery.
WASM_BUNDLES = {
    "demos/sandbox/pkg/embedded_3d_sandbox": 4_800_000,
    # Liquid Glass pure-WebGPU showcase measured 989,772 B gzipped (Rust 1.100.0, wasm-opt 134).
    "demos/liquid-glass/pkg/liquid_glass_web": 1_100_000,
    # Includes source compiler, embedded PNG resolution, declarative Liquid Glass, and 52 stories
    # (measured 6,384,074 B gzipped).
    "demos/playground/pkg/fret_web_player": 6_750_000,
    "demos/phantom-hud/pkg/phantom_hud_web": 5_450_000,
    "demos/three-kingdoms/pkg/three_kingdoms_web": 5_500_000,
    # Release + wasm-bindgen + wasm-opt. Studio measured 769,187 B (Rust 1.100.0).
    # The rich editor measured 1,596,711 B (Rust 1.101.0).
    "demos/studio/pkg/studio_web": 820_000,
    "demos/rich-editor/pkg/rich_editor_web": 1_740_000,
    # Node Graph measured 4,670,489 B (Rust 1.100.0, wasm-opt 134, no source features).
    "demos/node-graph/pkg/node_graph_web": 5_138_000,
    "demos/code-ide/pkg/code_ide_web": 1_660_000,
    # Table & Grid measured 4,230,886 B (Rust 1.100.0, wasm-opt 134, no source features).
    "demos/table/pkg/table_web": 4_660_000,
    # Dopesheet measured 4,488,540 B (Rust 1.100.0, wasm-opt 134, no source features).
    "demos/dopesheet/pkg/dopesheet_web": 4_940_000,
    # Release + wasm-bindgen gzip before wasm-opt: 5,457,049 and 5,659,140 bytes.
    "demos/water-tracker/pkg/water_tracker_web": 6_000_000,
    "demos/streaming-ui/pkg/streaming_ui_web": 6_230_000,
}
BUILD_FLAG = {b"export const hasWasm = false;\n": False, b"export const hasWasm = true;\n": True}
WASM_HEADER = b"\0asm\x01\x00\x00\x00"
INDEX_LINK = re.compile(r"^\s*[-+*]\s+\[[^\]]+\]\(\s*(?:<([^>]+)>|([^()\s]+))\s*\)")
FRET_EXAMPLE = re.compile(r"^```fret[ \t]*\n(.*?)^```[ \t]*$", re.MULTILINE | re.DOTALL)


class Page(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.stack: list[str] = []
        self.issues: list[str] = []
        self.doctype = False
        self.sections: set[str] = set()
        self.anchors: set[str] = set()
        self.images: list[str] = []
        self.links: list[tuple[int, str]] = []
        self.showcase: str | None = None
        self.card_links: dict[str, set[str]] = {}
        self.card_images: dict[str, set[str]] = {}
        self.card_backends: dict[str, str] = {}
        self.card_categories: dict[str, str] = {}
        self.card_commands: dict[str, str] = {}
        self.cmd_chip_depth = 0
        self.in_cmd_code = False
        self.cmd_parts: list[str] = []
        self.copy_buttons: set[str] = set()
        self.primary: dict[str, str] = {}
        self.primary_links: list[str] = []
        self.primary_depth = 0
        self.heading_ids: set[str] = set()
        self.fret_snippets: list[tuple[str, list[str]]] = []
        self.in_fret_snippet = False

    def handle_decl(self, decl: str) -> None:
        self.doctype = decl.lower() == "doctype html"

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        line, _ = self.getpos()
        attributes = dict(attrs)
        if len(attributes) != len(attrs):
            self.issues.append(f"{line}: duplicate attribute on <{tag}>")
        if "editor-status" in (attributes.get("class") or "").split() and (
            tag != "div" or attributes.get("role") != "region" or attributes.get("aria-label") != "Editor status"
        ):
            self.issues.append(f"{line}: editor status must be a labeled div region to avoid site footer styles")
        if tag == "a" and "a" in self.stack:
            self.issues.append(f"{line}: nested links")
        if tag not in {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta",
                       "param", "source", "track", "wbr"}:
            self.stack.append(tag)
        if tag in {"h2", "h3"} and "main" in self.stack and attributes.get("id"):
            self.sections.add(attributes["id"])
        if tag in {"h1", "h2", "h3", "h4", "h5", "h6"} and "main" in self.stack and attributes.get("id"):
            self.heading_ids.add(attributes["id"])
        if tag == "nav" and attributes.get("aria-label") == "Primary":
            self.primary_depth = len(self.stack)
        if tag == "a" and self.primary_depth and (href := attributes.get("href")):
            self.primary_links.append(href)
        if tag == "article" and (key := attributes.get("id")):
            self.showcase = key
            if backend := attributes.get("data-backend"):
                self.card_backends[key] = backend
            if category := attributes.get("data-category"):
                self.card_categories[key] = category
        if self.showcase:
            if tag == "div" and "cmd-chip" in (attributes.get("class") or "").split():
                self.cmd_chip_depth = len(self.stack)
            if tag == "code" and self.cmd_chip_depth:
                self.in_cmd_code = True
                self.cmd_parts = []
            if tag == "button" and "copy-command" in (attributes.get("class") or "").split():
                self.copy_buttons.add(self.showcase)
            if tag == "a" and (href := attributes.get("href")):
                self.card_links.setdefault(self.showcase, set()).add(href)
                if "btn-primary" in (attributes.get("class") or "").split():
                    self.primary[self.showcase] = href
            if tag == "img" and (src := attributes.get("src")):
                self.card_images.setdefault(self.showcase, set()).add(src)
        for attr, value in attrs:
            if value is None:
                continue
            if attr == "id" or (tag == "a" and attr == "name"):
                if value in self.anchors or not value or re.search(r"\s", value):
                    self.issues.append(f"{line}: duplicate or invalid anchor {value!r}")
                self.anchors.add(value)
                if attr == "id" and value == "fret-snippet":
                    self.fret_snippets.append((tag, []))
                    if tag == "code":
                        self.in_fret_snippet = True
            elif tag == "img" and attr == "src":
                self.images.append(value)
                self.links.append((line, value))
            elif attr in {"href", "src", "poster"}:
                self.links.append((line, value))
            elif attr == "srcset":
                # A URL token may contain commas, as in a data URL.
                remaining = value
                while remaining := remaining.lstrip(" ,\t\r\n\f"):
                    url, *tail = remaining.split(None, 1)
                    self.links.append((line, url.rstrip(",")))
                    remaining = tail[0] if tail else ""
                    if not url.endswith(","):
                        remaining = remaining.partition(",")[2]

    def handle_endtag(self, tag: str) -> None:
        if tag == "nav" and self.primary_depth == len(self.stack):
            self.primary_depth = 0
        if tag == "div" and self.cmd_chip_depth == len(self.stack):
            self.cmd_chip_depth = 0
        if not self.stack or self.stack.pop() != tag:
            self.issues.append(f"{self.getpos()[0]}: unexpected closing tag </{tag}>")
        if tag == "code" and self.in_cmd_code:
            if self.showcase:
                self.card_commands[self.showcase] = "".join(self.cmd_parts).strip()
            self.in_cmd_code = False
            self.cmd_parts = []
        if tag == "article":
            self.showcase = None
            self.cmd_chip_depth = 0
            self.in_cmd_code = False
            self.cmd_parts = []
        if tag == "code":
            self.in_fret_snippet = False

    def handle_data(self, data: str) -> None:
        if self.in_cmd_code:
            self.cmd_parts.append(data)
        if self.in_fret_snippet and self.fret_snippets:
            self.fret_snippets[-1][1].append(data)


def link_error(
    source: str, value: str, files: dict[str, Path], pages: dict[str, Page]
) -> str | None:
    try:
        url = urlsplit(value.strip())
    except ValueError:
        return f"invalid URL {value!r}"
    if url.scheme or url.netloc:
        return None
    path = unquote(url.path)
    if path.startswith("/"):
        return f"root-relative URL {value!r} breaks Pages project paths"
    if "\\" in path:
        return f"invalid path separator in {value!r}"

    target = posixpath.normpath(posixpath.join(posixpath.dirname(source), path)) if path else source
    if target == ".." or target.startswith("../"):
        return f"URL {value!r} escapes the site directory"
    if path.endswith("/") or target not in files:
        target = posixpath.normpath(posixpath.join(target, "index.html"))
    if target not in files:
        return f"missing target for {value!r}"

    if target in {"demos/gallery/index.html", "demos/playground/index.html"}:
        query = parse_qs(url.query, keep_blank_values=True)
        stories = query.get("story", [])
        if stories and (len(stories) != 1 or stories[0] not in STORIES):
            return f"invalid gallery story in {value!r}"
        if target == "demos/playground/index.html":
            presets = query.get("preset", [])
            if presets and (len(presets) != 1 or f"demos/playground/presets/{presets[0]}.fret" not in files):
                return f"invalid playground preset in {value!r}"
    fragment = unquote(url.fragment.split(":~:", 1)[0])
    if target in pages and fragment and fragment.lower() != "top":
        if fragment not in pages[target].anchors:
            return f"missing anchor #{fragment} in {target} (from {value!r})"
    return None


def verify_wasm(files: dict[str, Path], require_wasm: bool, errors: list[str]) -> None:
    flag = files.get("assets/site-build.js")
    has_wasm = BUILD_FLAG.get(flag.read_bytes()) if flag else None
    if flag and has_wasm is None:
        errors.append("assets/site-build.js must export hasWasm as true or false")
    if require_wasm and has_wasm is not True:
        errors.append("assets/site-build.js must export hasWasm = true for a WASM release")

    bundle_files = set()
    if require_wasm or has_wasm:
        for bundle, max_gzip in WASM_BUNDLES.items():
            glue_name, wasm_name = f"{bundle}.js", f"{bundle}_bg.wasm"
            bundle_files.update((glue_name, wasm_name))
            if glue_name not in files:
                errors.append(f"missing WASM glue {glue_name}")
            elif posixpath.basename(wasm_name) not in files[glue_name].read_text(encoding="utf-8"):
                errors.append(f"{glue_name} must load {posixpath.basename(wasm_name)}")
            if wasm_name not in files:
                errors.append(f"missing WASM binary {wasm_name}")
            else:
                binary = files[wasm_name].read_bytes()
                if not binary.startswith(WASM_HEADER) or len(binary) == len(WASM_HEADER):
                    errors.append(f"invalid WASM binary {wasm_name}")
                else:
                    size = len(gzip.compress(binary, mtime=0))
                    if size > max_gzip:
                        errors.append(f"{wasm_name} exceeds its gzip budget ({size:,} B > {max_gzip:,} B)")

    for name in files:
        if (name.lower().endswith(".wasm") or "pkg" in name.split("/")) and name not in bundle_files:
            errors.append(f"unexpected WASM package file {name}")
    if require_wasm or has_wasm:
        verify_sprites(files, errors)


def verify_sprites(files: dict[str, Path], errors: list[str]) -> None:
    directory = "demos/three-kingdoms/sprites/"
    name = directory + "index.json"
    if name not in files:
        errors.append(f"missing sprite manifest {name}")
        return
    manifest = json.loads(files[name].read_text(encoding="utf-8"))
    if not isinstance(manifest, dict) or not manifest:
        errors.append(f"invalid sprite manifest {name}")
        return
    listed = set()
    for key, value in manifest.items():
        if not re.fullmatch(r"[0-9]+", key) or not isinstance(value, str) or not re.fullmatch(r"[a-z0-9_]+\.webp", value):
            errors.append(f"invalid texture entry {key!r} in {name}")
            continue
        path = directory + value
        if path in listed:
            errors.append(f"multiple texture IDs reference {path}")
        listed.add(path)
        if path not in files:
            errors.append(f"missing WebP sprite {path}")
            continue
        with files[path].open("rb") as sprite:
            header = sprite.read(12)
        if header[:4] != b"RIFF" or header[8:12] != b"WEBP":
            errors.append(f"invalid WebP sprite {path}")
    for path in files:
        if path.startswith(directory) and path != name and path not in listed:
            errors.append(f"unexpected sprite asset {path}")


def verify_demo_hub(page: Page, errors: list[str]) -> None:
    targets = {url for _, url in page.links}
    for link in ("../assets/demos-hub.js", "#starters", "./playground/", "./gallery/", "../docs/engine-integration.html"):
        if link not in targets:
            errors.append(f"Missing Demo Hub link to {link}")

    # Count web previews per card so native screenshots cannot mask a missing demo.
    previews = set()
    showcase_ids = {key.replace("_", "-"): key for key in SHOWCASES}
    for _, path in DEMOS[1:]:
        slug = path.removeprefix("demos/").rstrip("/")
        key = showcase_ids.get(slug, slug)
        if urlsplit(page.primary.get(key, "")).path != f"./{slug}/":
            errors.append(f"Missing interactive demo link to {path}")
        expected = "webgpu" if slug in {"studio", "phantom-hud", "sandbox", "liquid-glass"} else "both"
        if page.card_backends.get(key) != expected:
            errors.append(f"Incorrect rendering backend for {key}")
        images = page.card_images.get(key, set())
        if len(images) != 1 or not all(src.endswith((".png", ".gif", ".webp")) for src in images):
            errors.append(f"Missing or invalid demo preview for {key}")
        previews.update(images)
    if len(previews) != len(DEMOS) - 1:
        errors.append("The web demo cards must have distinct preview images")
    if (page.card_categories.keys() != page.card_backends.keys()
            or set(page.card_categories.values()) != {"apps", "studio", "games", "rendering"}):
        errors.append("Every Demo Hub showcase must belong to a filter category")

    commands = {**STARTERS, **WEB_NATIVE_COMMANDS}
    for key in NATIVE_DEMOS:
        source = f"https://github.com/fret-ui/fret/tree/main/crates/fret-host/examples/{key}"
        if page.card_backends.get(key) != "native" or page.primary.get(key) != source:
            errors.append(f"Missing native backend or source for {key}")
        commands[key] = f"cargo run -p fret-host --example {key}"
    for key, command in commands.items():
        if page.card_commands.get(key) != command:
            errors.append(f"Incorrect or missing run command for {key}")
    if extra := sorted(set(page.card_commands) - set(commands)):
        errors.append(f"Unexpected Demo Hub run commands: {', '.join(extra)}")
    if page.card_commands.keys() != page.copy_buttons:
        errors.append("Every Demo Hub command must have a corresponding copy button")


def verify_gallery(files: dict[str, Path], pages: dict[str, Page], errors: list[str]) -> None:
    base = "demos/gallery/"
    if manifest := files.get(base + "manifest.json"):
        data = json.loads(manifest.read_text(encoding="utf-8"))
        entries = data.get("stories") if isinstance(data, dict) else None
        if not isinstance(entries, list) or not all(isinstance(item, dict) for item in entries):
            errors.append("Invalid gallery manifest")
        else:
            ids = [item.get("id") for item in entries]
            if len(ids) != len(STORIES) or any(ids.count(key) != 1 for key in STORIES):
                errors.append("Gallery manifest must list every required story exactly once")
            for item in entries:
                key = item.get("id")
                filename = f"stories/{key}.fret"
                if (not isinstance(key, str) or key not in STORIES or item.get("category") != STORIES[key]
                        or item.get("source") != filename or not item.get("title") or not item.get("hint")):
                    errors.append(f"Invalid story metadata for {key}")
                elif source := files.get(base + filename):
                    text = source.read_text(encoding="utf-8")
                    if f'@story("{key}")' not in text or source.read_bytes() != (README.parent / "site" / base / filename).read_bytes():
                        errors.append(f"Story source mismatch for {key}")
            if catalog := files.get(base + "stories/locales/en.ftl"):
                messages = dict(line.split(" = ", 1) for line in catalog.read_text(encoding="utf-8").splitlines() if line)
                if data.get("messages") != messages:
                    errors.append("Gallery messages differ from the Fluent catalog")
            highlighted = data.get("highlighted")
            paths = {"host.rs", "story.toml", "stories/locales/en.ftl", *(f"stories/{key}.fret" for key in STORIES)}
            if not isinstance(highlighted, dict) or highlighted.keys() != paths:
                errors.append("Gallery manifest must highlight every story and companion file")
            else:
                for name, markup in highlighted.items():
                    if path := files.get(base + name):
                        verify_highlight(markup, path.read_text(encoding="utf-8"), name, errors)
    anchors = {
        base + "index.html": {"story-search", "story-groups", "story-title", "story-width", "story-reset",
                              "rtl", "backend-toggle", "fps", "surface", "source-tabs", "source-code", "tab-story",
                              "tab-host", "tab-package", "tab-catalog", "copy-source", "story-source", "story-edit"},
        "demos/playground/index.html": {"preset", "gallery-presets", "source", "apply", "diagnostics",
                                        "gutter", "splitter", "auto-apply", "drawer-toggle", "drawer-body",
                                        "source-tabs", "copy-source", "explorer-toggle", "story-search", "story-groups",
                                        "editor-canvas", "editor-surface", "editor-input", "editor-mode", "editor-cursor", "source-code",
                                        "viewport", "rtl", "backend-toggle", "patch", "game-checks"},
        "demos/index.html": {"demo-grid", *SHOWCASES, "demo-filter", "filter-count", "filter-empty",
                             "reset-filters", "starters", "capabilities", "copy-status"},
        "index.html": {"showcases", *SHOWCASES},
        "demos/rich-editor/index.html": {"main", "fallback", "surface", "keys", "controls", "document", "theme",
                                         "direction", "stream", "editor-input", "backend-toggle", "telemetry", "capability"},
        "demos/code-ide/index.html": {"main", "fallback", "workbench", "surface", "editor-input", "keys", "controls",
                                     "mode", "theme", "search-input", "search-prev", "search-next", "matches", "undo", "redo",
                                     "review", "hunk-prev", "hunk-next", "hunk-count", "accept-hunk", "reject-hunk", "ai-controls",
                                     "accept-all", "reject-all", "stream-toggle", "stream-reset", "backend-toggle", "telemetry",
                                     "capability", "status", "a11y-announce"},
        "demos/table/index.html": {"main", "fallback", "workbench", "viewport", "surface", "keys", "controls",
                                   "theme", "direction", "preset", "filter", "filter-controls", "select-all", "clear-selection", "reset",
                                   "backend-toggle", "telemetry", "status", "capability", "a11y-announce"},
        "demos/dopesheet/index.html": {"main", "fallback", "workbench", "viewport", "surface", "keys", "controls",
                                      "theme", "mode", "preset", "fit", "reset", "backend-toggle", "telemetry",
                                      "status", "capability", "a11y-announce"},
        "demos/node-graph/index.html": {"main", "fallback", "workbench", "viewport", "surface", "keys", "controls",
                                        "theme", "fit", "reset", "inspect", "backend-toggle", "telemetry", "status",
                                        "capability", "a11y-announce"},
        "demos/water-tracker/index.html": {"fallback", "surface", "keys", "controls", "backend-toggle",
                                           "add", "undo", "reset", "shake", "motion", "volume", "telemetry"},
        "demos/streaming-ui/index.html": {"fallback", "surface", "keys", "controls", "backend-toggle",
                                         "pause", "restart", "speed", "telemetry", "drag"},
        "demos/three-kingdoms/index.html": {"fallback", "surface", "keys", "controls", "backend-toggle",
                                            "capability", "status", "telemetry"},
        "demos/phantom-hud/index.html": {"fallback", "surface", "keys", "controls",
                                         "capability", "status", "telemetry"},
        "demos/studio/index.html": {"fallback", "workbench", "capability", "status", "telemetry"},
        "demos/liquid-glass/index.html": {"fallback", "surface", "controls", "capability", "status", "telemetry"},
        "components/index.html": {"main", "comp-search", "sidebar-list", "comp-title", "surface", "code-tabs", "api", "api-tables"},
    }
    for name, required in anchors.items():
        if page := pages.get(name):
            for anchor in sorted(required - page.anchors):
                errors.append(f"Missing #{anchor} in {name}")
    if page := pages.get(base + "index.html"):
        targets = {url for _, url in page.links}
        for target in ("../playground/?story=app", "https://github.com/fret-ui/fret/blob/main/site/demos/gallery/stories/app.fret"):
            if target not in targets:
                errors.append(f"Gallery is missing link {target}")
    if demos := pages.get("demos/index.html"):
        verify_demo_hub(demos, errors)
    for key, credit in SHOWCASES.items():
        media = f"media/{key}_showcase.png"
        if path := files.get(media):
            if path.stat().st_size > 350_000 or not path.read_bytes().startswith(b"\x89PNG\r\n\x1a\n"):
                errors.append(f"Invalid or oversized PNG {media}")
        slug = key.replace("_", "-")
        repo = f"https://github.com/fret-ui/fret/tree/main/crates/fret-host/examples/{key}"
        source = "scene.fret" if key == "water_tracker" else "relocation.fret"
        if path := files.get(f"demos/{slug}/{source}"):
            if path.read_bytes() != (README.parent / "crates/fret-host/examples" / key / source).read_bytes():
                errors.append(f"Source mismatch for {slug}/{source}")
        demo = f"demos/{slug}/index.html"
        if page := pages.get(demo):
            targets = {url for _, url in page.links}
            if "../../" + media not in page.images or not {repo, credit, f"./{source}", f"./{slug}.js"} <= targets:
                errors.append(f"Missing preview, player, source or attribution in {demo}")
        for name, prefix, link in (("index.html", "./", f"./demos/{slug}/"), ("demos/index.html", "../", f"./{slug}/")):
            if page := pages.get(name):
                if (page.card_backends.get(key) != "both" or page.primary.get(key) != link
                        or prefix + media not in page.card_images.get(key, set())
                        or not {repo, credit} <= page.card_links.get(key, set())):
                    errors.append(f"Missing {key} live link, capture, source or attribution in {name}")
    for name in ("best-practices.md", "recipes.md"):
        if path := files.get("docs/authoring/" + name):
            if "Fret Best Practices" in path.read_text(encoding="utf-8").splitlines()[:3]:
                errors.append(f"Authoring reference collision for {name}")
    guide = README.parent / "docs/best-practices.md"
    if guide.is_file():
        expected_heading = guide.read_text(encoding="utf-8").splitlines()[0]
        published_guide = files.get("docs/best-practices.md")
        if published_guide is None or not published_guide.read_text(encoding="utf-8").startswith(expected_heading):
            errors.append("Missing or overwritten best practices guide")


def verify_docs(files: dict[str, Path], pages: dict[str, Page], errors: list[str]) -> None:
    root = README.parent
    sources = {p.relative_to(root).as_posix(): p for p in (root / "docs").rglob("*.md")}
    sources.update({dest: root / origin for origin, dest in SKILL_DOC_MAP.items()})
    published = {source.relative_to(root).as_posix(): name[5:] for name, source in sources.items()}
    # Check links against the original repository location, including relocated
    # authoring references. Every destination must survive HTML rendering.
    link_or_code = re.compile(r"!?\[(?:[^\]`]|`[^`]*`)*\]\(([^)\s]+)\)|`[^`]*`")
    for name, source in sources.items():
        if name not in files or files[name].read_bytes() != source.read_bytes():
            errors.append(f"Missing or modified raw Markdown {name}")
        rendered = name[:-3] + ".html"
        page = pages.get(rendered)
        if not page or "main" not in page.anchors:
            errors.append(f"Missing rendered document {rendered}")
            continue
        links = {url for _, url in page.links}
        origin = source.relative_to(root).as_posix()
        doc = Document(root, origin, name[5:], published)
        in_fence = False
        for line in source.read_text(encoding="utf-8").splitlines():
            if line.lstrip().startswith(("```", "~~~")):
                in_fence = not in_fence
                continue
            if not in_fence:
                for match in link_or_code.finditer(line):
                    if match[1] and doc.link(match[1], match[0].startswith("!")) not in links:
                        errors.append(f"Missing Markdown link {match[1]!r} in {rendered}")
        edit = "https://github.com/fret-ui/fret/edit/main/" + origin
        if not {posixpath.basename(name), edit} <= links:
            errors.append(f"Missing raw or edit link in {rendered}")
        for section in page.sections:
            if "#" + section not in links:
                errors.append(f"Missing TOC entry for #{section} in {rendered}")
        for link in links:
            url = urlsplit(link)
            if not url.scheme and url.path.endswith(".md") and link != posixpath.basename(name):
                errors.append(f"Unrendered documentation link in {rendered}: {link}")

    for name in ("index.html", "components/index.html", "demos/index.html", "demos/playground/index.html", "demos/gallery/index.html"):
        if name in pages and not any(url.endswith("/docs/") for _, url in pages[name].links):
            errors.append(f"Missing docs hub link in {name}")
    if "docs/index.html" in pages:
        hub = {url for _, url in pages["docs/index.html"].links}
        for _, entries in DOC_SECTIONS:
            for _, name in entries:
                if name[:-3] + ".html" not in hub:
                    errors.append(f"Missing docs hub entry for {name}")


def verify_highlight(markup, source, name, errors):
    allowed = r'</span>|<span class="(?:source-line|tok-(' + '|'.join(sorted(SCOPES)) + r'))">'
    if not isinstance(markup, str) or len(set(re.findall(allowed, markup)) - {''}) < 2:
        errors.append(f"Missing semantic highlights for {name}")
        return
    parser = Page()
    parser.feed(markup)
    parser.close()
    plaintext = re.sub(allowed, '', markup)
    if parser.issues or parser.stack or '<' in plaintext or unescape(plaintext) != source:
        errors.append(f"Unsafe or lossy highlighted source for {name}")


def verify_search(files: dict[str, Path], pages: dict[str, Page], errors: list[str]) -> None:
    index = files.get("docs/search-index.json")
    if not index:
        return
    if index.stat().st_size >= 300_000:
        errors.append("Docs search index exceeds 300 KB")
    try:
        data = json.loads(index.read_text(encoding="utf-8"))
    except (UnicodeError, ValueError) as error:
        errors.append(f"Invalid docs search index: {error}")
        return
    if not isinstance(data, list):
        errors.append("Docs search index must be a list of pages")
        return
    expected = {name[5:]: page for name, page in pages.items() if name.startswith("docs/")}
    covered = set()
    for item in data:
        if (not isinstance(item, dict) or set(item) != {"title", "section", "path", "headings", "excerpt"}
                or not all(isinstance(item[key], str) and item[key].strip() for key in ('title', 'section', 'path', 'excerpt'))):
            errors.append("Invalid docs search entry")
            continue
        path = item["path"]
        if path not in expected or path in covered:
            errors.append(f"Unexpected or duplicate docs search path {path!r}")
            continue
        covered.add(path)
        page = expected[path]
        headings = item["headings"]
        if not isinstance(headings, list) or any(
            not isinstance(heading, list) or len(heading) != 2
            or not all(isinstance(value, str) and value.strip() for value in heading)
            or not heading[0].startswith('#') for heading in headings
        ):
            errors.append(f"Invalid docs search headings for {path}")
        else:
            anchors = {anchor[1:] for anchor, _ in headings}
            if anchors != page.heading_ids or len(headings) != len(anchors):
                errors.append(f"Missing, duplicate or invalid docs search anchors for {path}")
        if not {"docs-search", "search-input", "search-results"} <= page.anchors:
            errors.append(f"Missing search controls in {path}")
    if missing := expected.keys() - covered:
        errors.append(f"Missing docs search pages: {', '.join(sorted(missing))}")


def verify_primary_nav(pages: dict[str, Page], errors: list[str]) -> None:
    for name, page in pages.items():
        if name == "index.html" or name.startswith(("docs/", "demos/", "components/")):
            root = '../' * name.count('/') or './'
            expected = [path if path.startswith('https://') else root + path for _, path in PRIMARY_LINKS]
            if page.primary_links != expected:
                errors.append(f"Inconsistent primary navigation in {name}")


def verify(dist: Path, require_wasm: bool) -> list[str]:
    if not dist.is_dir():
        return [f"site directory does not exist: {dist}"]

    files: dict[str, Path] = {}
    pages: dict[str, Page] = {}
    errors: list[str] = []
    for path in sorted(dist.rglob("*")):
        name = path.relative_to(dist).as_posix()
        if path.is_symlink():
            errors.append(f"symlink in Pages output: {name}")
        elif path.is_file():
            files[name] = path
            if path.suffix.lower() in {".html", ".htm"}:
                page = Page()
                page.feed(path.read_text(encoding="utf-8"))
                page.close()
                if not page.doctype or page.stack:
                    errors.append(f"{name}: missing HTML doctype or unclosed tags {page.stack}")
                errors.extend(f"{name}:{issue}" for issue in page.issues)
                pages[name] = page

    if ".nojekyll" not in files:
        errors.append("missing .nojekyll")
    for name in REQUIRED_FILES:
        if name not in files or files[name].stat().st_size == 0:
            errors.append(f"missing or empty required file {name}")

    if landing := pages.get("index.html"):
        if len(landing.fret_snippets) != 1 or landing.fret_snippets[0][0] != "code":
            errors.append("index.html must contain exactly one <code id=\"fret-snippet\"> element")
        else:
            snippet = "".join(landing.fret_snippets[0][1])
            examples = FRET_EXAMPLE.findall(README.read_text(encoding="utf-8"))
            if not snippet or snippet not in examples:
                errors.append("index.html #fret-snippet must match a fenced Fret example in README.md")
        original = (README.parent / "site/index.html").read_text(encoding="utf-8")
        rendered = files["index.html"].read_text(encoding="utf-8")
        expected = f"Browse {len(DEMOS) - 1} Live Demos"
        if expected not in original or expected not in rendered:
            errors.append(f"index.html must advertise the current demo count with '{expected}'")
        for language in ("fret", "rust"):
            pattern = rf'<code id="{language}-snippet">(.*?)</code>'
            raw = re.search(pattern, original, re.DOTALL)
            result = re.search(pattern, rendered, re.DOTALL)
            if raw and result:
                verify_highlight(result[1], unescape(raw[1]), f"{language} homepage snippet", errors)
            else:
                errors.append(f"Missing homepage {language} snippet")

    links = [(source, line, target) for source, page in pages.items() for line, target in page.links]
    verify_docs(files, pages, errors)
    verify_search(files, pages, errors)
    verify_primary_nav(pages, errors)
    curated = ["docs/" + name for _, entries in DOC_SECTIONS for _, name in entries]
    if "llms.txt" in files:
        index = files["llms.txt"].read_text(encoding="utf-8")
        index_links = []
        for line, text in enumerate(index.splitlines(), 1):
            match = INDEX_LINK.match(text)
            if match:
                index_links.append(("llms.txt", line, match[1] or match[2]))
        expected = curated + ["components/"] + [link for _, link in DEMOS] + ["llms-full.txt"]
        if [url for _, _, url in index_links] != expected:
            errors.append("llms.txt must list all canonical Markdown documents, demos and llms-full.txt")
        links.extend(index_links)
    if "llms-full.txt" in files:
        full = files["llms-full.txt"].read_text(encoding="utf-8")
        parts = ["# Fret documentation"]
        parts.extend(files[name].read_text(encoding="utf-8").rstrip("\n") for name in curated if name in files)
        if full != "\n\n---\n\n".join(parts) + "\n":
            errors.append("llms-full.txt differs from the canonical Markdown collection")

    for source, line, target in links:
        error = link_error(source, target, files, pages)
        if error:
            errors.append(f"{source}:{line}: {error}")
    verify_gallery(files, pages, errors)
    if api_ref := files.get("components/api-reference.json"):
        try:
            api_data = json.loads(api_ref.read_text(encoding="utf-8"))
            comps = api_data.get("components") if isinstance(api_data, dict) else None
            if not isinstance(comps, dict) or len(comps) < 100:
                errors.append("components/api-reference.json must expose at least 100 extracted components")
        except (UnicodeError, ValueError) as error:
            errors.append(f"Invalid components/api-reference.json: {error}")
    verify_wasm(files, require_wasm, errors)
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dist", required=True, type=Path, help="Path to the assembled site")
    parser.add_argument("--require-wasm", action="store_true", help="Require the WASM demo bundles and their assets")
    args = parser.parse_args()

    try:
        errors = verify(args.dist.resolve(), args.require_wasm)
    except (OSError, ValueError) as error:
        errors = [str(error)]
    if errors:
        print("Site verification failed:", file=sys.stderr)
        for error in errors:
            print(f"  {error}", file=sys.stderr)
        return 1

    print(f"Verified Fret site at {args.dist}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
