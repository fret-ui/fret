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
from pathlib import Path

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
    ("Overview", (("Why Fret?", "why-fret.md"),)),
    ("Authoring", (
        ("Frozen `@fret(1)` EBNF quick reference", "ebnf-quickref.md"),
        ("Layout & DSL best practices", "authoring/best-practices.md"),
        *((("Fret best practices", "best-practices.md"),) if (ROOT / "docs/best-practices.md").is_file() else ()),
        ("The `.fret` language specification", "fret-language-spec.md"),
        ("Package and binary ABI specification", "fret-pkg-abi-spec.md"),
        ("Authoring recipes", "authoring/recipes.md"),
        ("Design system", "design-system.md"),
        ("Component craft standards", "component-craft-standards.md"),
        ("Custom controls cookbook", "custom-controls-cookbook.md"),
    )),
    ("Runtime and integration", (
        ("Architecture", "architecture.md"),
        ("Core contracts and budgets", "contracts.md"),
        ("Engine integration guide", "engine-integration.md"),
        ("UI semantics and layer boundaries", "ui-semantics-matrix.md"),
        ("Architecture decision records", "adr/README.md"),
    )),
    ("Verification and roadmap", (
        ("Testing `.fret` contracts", "testing.md"),
        ("Implementation plans", "plans/README.md"),
        ("Fret v1 cutover plan", "plans/23-fret-v1-cutover.md"),
        ("Future roadmap", "roadmap.md"),
    )),
)
DEMOS = (
    ("Live WASM demos", "demos/"),
    ("Pixel Art Water Tracker", "demos/water-tracker/"),
    ("Move Planner — Streaming UI", "demos/streaming-ui/"),
    ("Hot-reload playground", "demos/playground/"),
    ("Interactive component gallery", "demos/gallery/"),
    ("3D embedded sandbox", "demos/sandbox/"),
    ("Phantom HUD", "demos/phantom-hud/"),
    ("Three Kingdoms party menu", "demos/three-kingdoms/"),
    ("Studio workbench", "demos/studio/"),
)
PLAYER_BUNDLES = (
    ("water-tracker", "water_tracker_web"),
    ("streaming-ui", "streaming_ui_web"),
    ("playground", "fret_web_player"),
    ("phantom-hud", "phantom_hud_web"),
    ("three-kingdoms", "three_kingdoms_web"),
    ("studio", "studio_web"),
)

IGNORE_SITE_FILES = shutil.ignore_patterns(
    "build_site.py", "verify_site.py", "controllers.rs", "wasm-demos", "__pycache__", ".DS_Store", "target", "target-*"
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
    for path in sorted((gallery / "stories").glob("*.fret")):
        source = path.read_text(encoding="utf-8")
        label = re.search(r'^// Gallery: (.+?) \| (.+?) \| (.+)$', source, re.MULTILINE)
        if not label or f'@story("{path.stem}")' not in source:
            raise ValueError(f"Missing gallery metadata in {path.name}")
        category, title, hint = label.groups()
        entries.append(dict(id=path.stem, title=title, category=category, hint=hint,
                            source=f"stories/{path.name}"))
    order = ["App", "Studio", "Game & HUD", "Rendering & Motion", "Localization"]
    entries.sort(key=lambda entry: order.index(entry["category"]))
    # The web player accepts a single source file. Supply the story's literal
    # messages separately so both browser entry points can resolve them.
    catalog = (gallery / "stories/locales/en.ftl").read_text(encoding="utf-8")
    messages = dict(line.split(" = ", 1) for line in catalog.splitlines() if line)
    manifest = dict(stories=entries, messages=messages)
    (gallery / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


LINK_OR_CODE = re.compile(r"(!?\[(?:[^\]`]|`[^`]*`)*\]\()([^)\s]+)(\))|(`[^`]*`)")
REPO_BLOB_BASE = "https://github.com/fret-ui/fret/blob/main/"
SKILL_DOC_MAP = {
    ".agents/skills/fret-authoring/references/best-practices.md": "docs/authoring/best-practices.md",
    ".agents/skills/fret-authoring/references/recipes.md": "docs/authoring/recipes.md",
    ".agents/skills/fret-authoring/references/ebnf-quickref.md": "docs/ebnf-quickref.md",
}


def rewrite_published_markdown(text: str, repo_source: Path, dist_rel: Path, dist_files: set[str]) -> str:
    repo_dir = repo_source.relative_to(ROOT).parent
    dist_dir = dist_rel.parent
    out_lines: list[str] = []
    in_fence = False
    for line in text.splitlines(keepends=True):
        stripped = line.lstrip()
        if stripped.startswith("```") or stripped.startswith("~~~"):
            in_fence = not in_fence
            out_lines.append(line)
            continue
        if in_fence:
            out_lines.append(line)
            continue

        def replace(match: re.Match[str]) -> str:
            if match.group(4) is not None:
                return match.group(0)
            prefix, target, suffix = match.group(1), match.group(2), match.group(3)
            if target.startswith(("#", "http://", "https://", "mailto:")):
                return match.group(0)
            path_part, hash_sep, frag = target.partition("#")
            if not path_part:
                return match.group(0)
            # First check if the link already resolves inside dist.
            dist_candidate = os.path.normpath((dist_dir / path_part).as_posix()).replace("\\", "/")
            if dist_candidate in dist_files:
                return match.group(0)
            # Otherwise resolve against the repository source path.
            repo_candidate = os.path.normpath((repo_dir / path_part).as_posix()).replace("\\", "/")
            mapped = SKILL_DOC_MAP.get(repo_candidate)
            if mapped and mapped in dist_files:
                rel = os.path.relpath(mapped, dist_dir.as_posix()).replace("\\", "/")
                return f"{prefix}{rel}{hash_sep}{frag}{suffix}"
            if repo_candidate in dist_files:
                rel = os.path.relpath(repo_candidate, dist_dir.as_posix()).replace("\\", "/")
                return f"{prefix}{rel}{hash_sep}{frag}{suffix}"
            if not repo_candidate.startswith("..") and (ROOT / repo_candidate).exists():
                kind = "tree" if (ROOT / repo_candidate).is_dir() else "blob"
                return f"{prefix}https://github.com/fret-ui/fret/{kind}/main/{repo_candidate}{hash_sep}{frag}{suffix}"
            return match.group(0)

        out_lines.append(LINK_OR_CODE.sub(replace, line))
    return "".join(out_lines)


def build_docs(out_dir: Path) -> None:
    docs = out_dir / "docs"
    copied: list[tuple[Path, Path]] = []
    for source in sorted((ROOT / "docs").rglob("*.md")):
        dst = docs / source.relative_to(ROOT / "docs")
        copy_file(source, dst)
        copied.append((source, dst))
    references = ROOT / ".agents/skills/fret-authoring/references"
    ebnf_src = references / "ebnf-quickref.md"
    ebnf_dst = docs / "ebnf-quickref.md"
    copy_file(ebnf_src, ebnf_dst)
    copied.append((ebnf_src, ebnf_dst))
    for name in ("best-practices.md", "recipes.md"):
        src = references / name
        dst = docs / "authoring" / name
        copy_file(src, dst)
        copied.append((src, dst))

    dist_files = {p.relative_to(out_dir).as_posix() for p in out_dir.rglob("*") if p.is_file()}
    for source, dst in copied:
        raw = dst.read_text(encoding="utf-8")
        rewritten = rewrite_published_markdown(raw, source, dst.relative_to(out_dir), dist_files)
        if rewritten != raw:
            dst.write_text(rewritten, encoding="utf-8")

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
    for args in (
        ("-p", "fret-wgpu", "--example", "embedded_3d_sandbox"),
        ("--manifest-path", "site/wasm-demos/Cargo.toml", "--lib", "--bins"),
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
        build_docs(dist)
        build_gallery(dist)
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
