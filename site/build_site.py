#!/usr/bin/env python3
"""Assemble the static GitHub Pages output directory (and optional WASM bundles).

Usage:
  python3 site/build_site.py --out dist
  python3 site/build_site.py --out dist --with-wasm
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from html import unescape
from pathlib import Path

from extract_api import build_components_manifest
from highlight import highlight
from render_docs import render_page, render_index

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
WASM_TARGET = "wasm32-unknown-unknown"

SANDBOX_ASSETS = (
    "embedded_3d_sandbox_gamepad.mjs",
    "sandbox_hud.fret",
    "hud_glow.wgsl",
    "hud_particles.wgsl",
    "NotoSansHebrew.ttf",
    "NotoSansHebrew-OFL.txt",
)
FONT_FILES = (
    "InterVariable.ttf",
    "JetBrainsMonoVariable.ttf",
    "LICENSE-Inter.txt",
    "LICENSE-JetBrainsMono.txt",
)

DOC_SECTIONS = (
    ("Start & Tutorials", (
        ("Why Fret?", "why-fret.md"),
        ("Best Practices", "best-practices.md"),
        ("Authoring Best Practices", "authoring/best-practices.md"),
        ("Engine Integration", "engine-integration.md"),
    )),
    ("Concepts", (
        ("Architecture", "architecture.md"),
        ("Core Contracts & Budgets", "contracts.md"),
        ("Design System", "design-system.md"),
        ("UI Semantics Matrix", "ui-semantics-matrix.md"),
        ("Component Craft Standards", "component-craft-standards.md"),
    )),
    ("Recipes & Authoring", (
        ("Authoring Recipes", "authoring/recipes.md"),
        ("Custom Controls Cookbook", "custom-controls-cookbook.md"),
        ("Testing Contracts", "testing.md"),
    )),
    ("Reference", (
        ("Frozen @fret(1) Spec", "fret-language-spec.md"),
        ("EBNF Quickref", "ebnf-quickref.md"),
        ("Package & Binary ABI Spec", "fret-pkg-abi-spec.md"),
        ("ADRs", "adr/README.md"),
        ("Roadmap", "roadmap.md"),
        ("Implementation Plans", "plans/README.md"),
        ("Fret v1 Cutover", "plans/23-fret-v1-cutover.md"),
    )),
)
DEMOS = (
    ("Live WASM demos", "demos/"),
    ("Tahoe Liquid Glass", "demos/liquid-glass/"),
    ("Pixel Art Water Tracker", "demos/water-tracker/"),
    ("Move Planner — Streaming UI", "demos/streaming-ui/"),
    ("Rich Document Editor", "demos/rich-editor/"),
    ("Code IDE & AI Ghost Diff", "demos/code-ide/"),
    ("Node Graph", "demos/node-graph/"),
    ("Dopesheet", "demos/dopesheet/"),
    ("Data Table & Spatial Grid", "demos/table/"),
    ("Hot-reload playground", "demos/playground/"),
    ("Interactive component gallery", "demos/gallery/"),
    ("3D embedded sandbox", "demos/sandbox/"),
    ("Phantom HUD", "demos/phantom-hud/"),
    ("Three Kingdoms party menu", "demos/three-kingdoms/"),
    ("Studio workbench", "demos/studio/"),
)
PLAYER_BUNDLES = (
    ("liquid-glass", "liquid_glass_web"),
    ("water-tracker", "water_tracker_web"),
    ("streaming-ui", "streaming_ui_web"),
    ("rich-editor", "rich_editor_web"),
    ("code-ide", "code_ide_web"),
    ("node-graph", "node_graph_web"),
    ("dopesheet", "dopesheet_web"),
    ("table", "table_web"),
    ("playground", "fret_web_player"),
    ("phantom-hud", "phantom_hud_web"),
    ("three-kingdoms", "three_kingdoms_web"),
    ("studio", "studio_web"),
)

IGNORE_SITE_FILES = shutil.ignore_patterns(
    "*.py", "controllers.rs", "wasm-demos", "__pycache__", ".DS_Store", "target", "target-*"
)


def ignore_site_files(directory: str, names: list[str]) -> set[str]:
    for name in names:
        if name == "pkg" or Path(name).suffix.lower() == ".wasm":
            path = Path(directory, name).relative_to(ROOT)
            raise ValueError(f"Generated WASM artifact in site source: {path}")
    return IGNORE_SITE_FILES(directory, names)


def copy_file(src: Path, dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)


def copy_assets(out_dir: Path) -> None:
    for name in ("LICENSE-MIT", "LICENSE-APACHE"):
        copy_file(ROOT / name, out_dir / name)
    for name in ("fret-icon.svg", "fret-mono.svg", "favicon.svg"):
        copy_file(ROOT / "assets" / name, out_dir / "assets" / name)
    for source in sorted((ROOT / "docs/media").iterdir()):
        if source.is_file() and not source.name.startswith("."):
            copy_file(source, out_dir / "media" / source.name)
    copy_file(ROOT / "kits/fret-test/tests/goldens/dual-dark.png", out_dir / "media/dual-dark.png")

    fonts = ROOT / "kits/fret-ui-assets/assets/fret-ui-app/fonts"
    for name in FONT_FILES:
        copy_file(fonts / name, out_dir / "assets/fonts" / name)
    for name in SANDBOX_ASSETS:
        copy_file(ROOT / "examples" / name, out_dir / "demos/sandbox" / name)
    for demo, name in (("phantom-hud", "phantom_hud.fret"), ("three-kingdoms", "three_kingdoms_menu.fret")):
        copy_file(ROOT / "examples" / name, out_dir / "demos" / demo / name)
    for example, name in (("water_tracker", "scene.fret"), ("streaming_ui", "relocation.fret")):
        copy_file(ROOT / "crates/fret-host/examples" / example / name,
                  out_dir / "demos" / example.replace("_", "-") / name)


def build_kingdoms_sprites(out_dir: Path) -> None:
    cwebp = shutil.which("cwebp")
    if cwebp is None:
        raise ValueError("Install cwebp to build the Three Kingdoms sprite assets")

    # Keep runtime texture IDs and PNG inputs tied to the desktop art loader.
    art = (ROOT / "crates/fret-host/examples/three_kingdoms_menu/art.rs").read_text(encoding="utf-8")
    ids = dict(re.findall(r"pub const (TEX_\w+): TextureId = TextureId\((\d+)\);", art))
    entries = re.findall(r'(TEX_\w+),\s+include_bytes!\("[^\"]*/three_kingdoms_assets/([^\"]+\.png)"\)', art)
    source = ROOT / "examples/three_kingdoms_assets"
    if not entries or {name for _, name in entries} != {path.name for path in source.glob("*.png")}:
        raise ValueError("Three Kingdoms sprite manifest differs from the native art loader")
    sprites = out_dir / "demos/three-kingdoms/sprites"
    sprites.mkdir()
    manifest = {ids[key]: Path(name).with_suffix(".webp").name for key, name in entries}
    if len(manifest) != len(entries):
        raise ValueError("Duplicate texture ID in the Three Kingdoms sprite manifest")

    def encode(entry: tuple[str, str]) -> None:
        key, name = entry
        subprocess.run([
            cwebp, "-quiet", "-q", "84", "-alpha_q", "100", str(source / name),
            "-o", str(sprites / manifest[ids[key]]),
        ], check=True)

    with ThreadPoolExecutor(max_workers=4) as workers:
        list(workers.map(encode, entries))
    (sprites / "index.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


def build_gallery(out_dir: Path) -> None:
    gallery = out_dir / "demos/gallery"
    entries = []
    highlighted = {}
    for path in sorted((gallery / "stories").glob("*.fret")):
        source = path.read_text(encoding="utf-8")
        label = re.search(r'^// Gallery: (.+?) \| (.+?) \| (.+)$', source, re.MULTILINE)
        if not label or f'@story("{path.stem}")' not in source:
            raise ValueError(f"Missing gallery metadata in {path.name}")
        category, title, hint = label.groups()
        entries.append(dict(id=path.stem, title=title, category=category, hint=hint,
                            source=f"stories/{path.name}"))
        highlighted[f"stories/{path.name}"] = highlight(source, "fret", numbered=True)
    order = ["App", "Studio", "Game & HUD", "Rendering & Motion", "Localization"]
    entries.sort(key=lambda entry: order.index(entry["category"]))
    # The web player accepts a single source file. Supply the story's literal
    # messages separately so both browser entry points can resolve them.
    companions = {"host.rs": "rust", "story.toml": "toml", "stories/locales/en.ftl": "ftl"}
    for name, language in companions.items():
        source = (gallery / name).read_text(encoding="utf-8")
        highlighted[name] = highlight(source, language, numbered=True)
    catalog = (gallery / "stories/locales/en.ftl").read_text(encoding="utf-8")
    messages = dict(line.split(" = ", 1) for line in catalog.splitlines() if line)
    manifest = dict(stories=entries, messages=messages, highlighted=highlighted)
    (gallery / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, separators=(",", ":")) + "\n",
                                          encoding="utf-8")


def highlight_home(out_dir: Path) -> None:
    home = out_dir / "index.html"
    markup = home.read_text(encoding="utf-8")
    for language in ("fret", "rust"):
        pattern = rf'(<code id="{language}-snippet">)([^<]*)(</code>)'
        markup, count = re.subn(pattern, lambda m: m[1] + highlight(unescape(m[2]), language) + m[3], markup)
        if count != 1:
            raise ValueError(f"Expected one escaped {language} snippet on the homepage")
    home.write_text(markup, encoding="utf-8", newline="\n")


SKILL_DOC_MAP = {
    ".agents/skills/fret-authoring/references/best-practices.md": "docs/authoring/best-practices.md",
    ".agents/skills/fret-authoring/references/recipes.md": "docs/authoring/recipes.md",
    ".agents/skills/fret-authoring/references/ebnf-quickref.md": "docs/ebnf-quickref.md",
}


def build_docs(out_dir: Path) -> None:
    docs = out_dir / "docs"
    copied: list[tuple[Path, Path]] = []
    for source in sorted((ROOT / "docs").rglob("*.md")):
        dst = docs / source.relative_to(ROOT / "docs")
        copy_file(source, dst)
        copied.append((source, dst))
    for origin, destination in SKILL_DOC_MAP.items():
        source, dst = ROOT / origin, out_dir / destination
        copy_file(source, dst)
        copied.append((source, dst))

    # Keep the published Markdown byte-identical, including repository-relative links.
    published = {src.relative_to(ROOT).as_posix(): dst.relative_to(docs).as_posix() for src, dst in copied}
    search = [render_index(docs, DOC_SECTIONS)]
    search.extend(render_page(ROOT, docs, origin, name, published, DOC_SECTIONS) for origin, name in published.items())
    (docs / "search-index.json").write_text(json.dumps(search, ensure_ascii=False, separators=(",", ":")) + "\n",
                                          encoding="utf-8")

    index = [
        "# Fret",
        "",
        "> Fret is a retained UI runtime and typed `.fret` language for Rust engines and tools.",
    ]
    full = ["# Fret documentation"]
    for section, entries in DOC_SECTIONS:
        index.extend(("", f"## {section}", ""))
        for title, name in entries:
            index.append(f"- [{title}](docs/{name})")
            full.append((docs / name).read_text(encoding="utf-8").rstrip("\n"))

    index.extend(("", "## Component Library", "", "- [Interactive Component Library & API Reference](components/)"))
    index.extend(("", "## Live demos", ""))
    index.extend(f"- [{title}]({link})" for title, link in DEMOS)
    index.extend(("", "## Optional", "", "- [Documentation in one file](llms-full.txt)"))
    (out_dir / "llms.txt").write_text("\n".join(index) + "\n", encoding="utf-8")
    (out_dir / "llms-full.txt").write_text("\n\n---\n\n".join(full) + "\n", encoding="utf-8")


def build_wasm(out_dir: Path, target_dir: Path) -> None:
    wasm_bindgen = shutil.which("wasm-bindgen")
    if wasm_bindgen is None:
        raise ValueError("Install the wasm-bindgen-cli version pinned in Cargo.lock to build WASM demos")
    wasm_opt = shutil.which("wasm-opt")
    if wasm_opt is None:
        raise ValueError("Install wasm-opt to optimize the Pages WASM bundles")

    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(target_dir)
    env["CARGO_INCREMENTAL"] = "0"
    release = target_dir / WASM_TARGET / "release"
    cargo = ["cargo", "build", "--locked", "--release", "--target", WASM_TARGET]
    player = ("--manifest-path", "site/wasm-demos/Cargo.toml")
    precompiled = ("liquid_glass_web", "node_graph_web", "dopesheet_web", "table_web", "code_ide_web")
    bins = [name for _, name in PLAYER_BUNDLES if name != "fret_web_player" and name not in precompiled]
    for args in (
        (
            "--config", 'profile.release.opt-level="z"',
            "--config", "profile.release.lto=true",
            "--config", "profile.release.codegen-units=1",
            "--config", 'profile.release.panic="abort"',
            "-p", "fret-wgpu", "--example", "embedded_3d_sandbox",
        ),
        (*player, "--lib", *(arg for name in bins for arg in ("--bin", name))),
        # Keep the runtime compiler and hot-reload features out of precompiled studios.
        (*player, "--no-default-features", *(arg for name in precompiled for arg in ("--bin", name))),
    ):
        subprocess.run([*cargo, *args], cwd=ROOT, env=env, check=True)
    bundles = [("sandbox", "embedded_3d_sandbox", release / "examples")]
    bundles.extend((demo, name, release) for demo, name in PLAYER_BUNDLES)
    for demo, name, artifacts in bundles:
        pkg = out_dir / "demos" / demo / "pkg"
        pkg.mkdir(parents=True)
        subprocess.run([
            wasm_bindgen, "--target", "web", "--no-typescript", "--out-dir", str(pkg),
            str(artifacts / f"{name}.wasm"),
        ], cwd=ROOT, check=True)
        bg_wasm = pkg / f"{name}_bg.wasm"
        if not (pkg / f"{name}.js").is_file() or not bg_wasm.is_file():
            raise ValueError(f"wasm-bindgen did not produce both files for {name}")
        subprocess.run([
            wasm_opt,
            "-Oz",
            # Keep single-caller helpers together by name for better gzip compression across all demos.
            "--one-caller-inline-max-function-size=0",
            "--reorder-functions-by-name",
            "--enable-bulk-memory",
            "--enable-nontrapping-float-to-int",
            "--enable-sign-ext",
            "--enable-mutable-globals",
            str(bg_wasm),
            "-o",
            str(bg_wasm),
        ], check=True)


def assemble(out_dir: Path, with_wasm: bool, target_dir: Path) -> None:
    if ROOT.is_relative_to(out_dir) or out_dir.is_relative_to(SITE):
        raise ValueError("The output directory must be outside the site source and must not contain the checkout")
    if out_dir.exists() and (
        not out_dir.is_dir() or (any(out_dir.iterdir()) and not (out_dir / ".nojekyll").is_file())
    ):
        raise ValueError(f"Output is not an empty directory or an assembled Pages site: {out_dir}")
    if with_wasm and (target_dir.is_relative_to(out_dir) or out_dir.is_relative_to(target_dir)):
        raise ValueError("Cargo's target directory and the site output directory must be separate")

    out_dir.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=f".{out_dir.name}-", dir=out_dir.parent) as staging:
        dist = Path(staging) / "dist"
        shutil.copytree(SITE, dist, ignore=ignore_site_files)
        copy_assets(dist)
        highlight_home(dist)
        build_docs(dist)
        build_gallery(dist)
        build_components_manifest(ROOT, dist)
        if with_wasm:
            build_kingdoms_sprites(dist)
            build_wasm(dist, target_dir)

        state = "true" if with_wasm else "false"
        (dist / "assets/site-build.js").write_bytes(f"export const hasWasm = {state};\n".encode("ascii"))
        (dist / ".nojekyll").touch()
        if out_dir.exists():
            shutil.rmtree(out_dir)
        dist.rename(out_dir)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True, type=Path, help="Output directory for GitHub Pages artifact")
    parser.add_argument("--with-wasm", action="store_true", help="Compile wasm32 demos and run wasm-bindgen")
    parser.add_argument("--target-dir", type=Path, default=None, help="Optional CARGO_TARGET_DIR override")
    args = parser.parse_args()

    out_dir = args.out.resolve()
    target_dir = args.target_dir or Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
    try:
        assemble(out_dir, args.with_wasm, target_dir.resolve())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Site build failed: {error}", file=sys.stderr)
        return 1

    print(f"Assembled Fret site at {out_dir}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
