#!/usr/bin/env python3
"""Verify publish order and crate archives for the root and kits workspaces."""

from __future__ import annotations

import argparse
import gzip
from graphlib import CycleError, TopologicalSorter
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tarfile
import zlib

ROOT = Path(__file__).resolve().parent.parent
LICENSES = ("LICENSE-APACHE", "LICENSE-MIT")
TEST_DIRECTORIES = {"tests", "fixtures", "test-fixtures", "testdata", "goldens", "snapshots"}
REGISTRIES = (
    ("fret-ui-app", "fret-ui-app"),
    ("fret-ui-studio", "fret-ui-studio"),
    ("fret-ui-icons", "fret-ui-icons"),
    ("fret-ui-game", "fret-ui-game"),
    ("stories", "fret-ui-stories"),
    ("recipes/hud", "fret-ui-hud"),
)
LICENSED_KITS = {
    "fret-datetime", "fret-dockspace", "fret-fluent", "fret-game", "fret-graph", "fret-lsp",
    "fret-timeline", "fret-tooling", "fret-ui-assets",
}
# Recognize the repository's out-of-line unit modules, including platform/feature guards.
TEST_MODULE = re.compile(
    rb"(?m)^[ \t]*#\[cfg\(\s*(?:test|all\(\s*test\s*(?:,[^\]]*)?\))\s*\)\]\s*"
    rb"(?:pub(?:\([^)]*\))?\s+)?mod\s+(tests|test_support|\w*_tests)\s*;"
)


def check_archive(
    path: Path,
    expected: dict[str, bytes],
    *,
    check_assets: bool = False,
    entry_files: tuple[str, ...] = ("src/lib.rs",),
) -> None:
    root = PurePosixPath(path.stem)
    entries = set(entry_files)
    required = {"Cargo.toml"} | entries | expected.keys()
    if check_assets:
        required.add("build.rs")
    found: set[str] = set()
    test_files: set[PurePosixPath] = set()
    test_modules: set[PurePosixPath] = set()
    try:
        with gzip.open(path, "rb") as compressed:
            with tarfile.open(fileobj=compressed, mode="r|") as archive:
                for member in archive:
                    member_path = PurePosixPath(member.name)
                    if not member_path.is_relative_to(root) or ".." in member_path.parts:
                        raise ValueError(f"{path.name}: invalid archive path: {member.name}")
                    relative = member_path.relative_to(root)
                    in_source = relative.parts[:1] == ("src",)
                    is_test_file = (
                        relative.name in {"tests.rs", "test_support.rs"}
                        or relative.name.endswith("_tests.rs")
                    )
                    if (
                        (is_test_file and not (in_source and member.isfile()))
                        or not TEST_DIRECTORIES.isdisjoint(relative.parts)
                    ):
                        raise ValueError(f"{path.name}: test path included: {relative}")
                    name = relative.as_posix()
                    if is_test_file:
                        test_files.add(relative)
                    if name in required:
                        if name in found or not member.isfile():
                            raise ValueError(f"{path.name}: expected one regular {name} file")
                        found.add(name)
                    elif check_assets and relative.parts[:1] == ("assets",) and not member.isdir():
                        raise ValueError(f"{path.name}: unexpected asset: {relative}")
                    scan_modules = in_source and relative.suffix == ".rs" and member.isfile()
                    if name not in expected and not scan_modules:
                        continue
                    with archive.extractfile(member) as payload:
                        content = payload.read()
                    if name in expected and content != expected[name]:
                        raise ValueError(f"{path.name}: {name} does not match the source bytes")
                    if scan_modules:
                        # A crate entry or mod.rs declares siblings. Other files declare children.
                        module_dir = (relative.parent if name in entries or relative.name == "mod.rs"
                                      else relative.with_suffix(""))
                        test_modules.update(module_dir / f"{module.decode('ascii')}.rs"
                                            for module in TEST_MODULE.findall(content))
            # Tar's end marker precedes the gzip trailer. Read through it to validate CRC and size.
            while compressed.read(64 * 1024):
                pass
    except (EOFError, OSError, tarfile.TarError, zlib.error) as error:
        raise ValueError(f"{path.name}: invalid archive: {error}") from error
    stray = sorted(test_files - test_modules)
    if stray:
        raise ValueError(f"{path.name}: test path included: {', '.join(map(str, stray))}")
    missing = sorted(required - found)
    if missing:
        raise ValueError(f"{path.name}: missing {', '.join(missing)}")


def publishable_members(manifest: str) -> list[dict]:
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--no-deps", "--format-version", "1", "--locked",
         "--manifest-path", manifest],
        cwd=ROOT,
        text=True,
    ))
    members = set(metadata["workspace_members"])
    # Cargo represents publish = false as an empty registry list and unrestricted publishing as null.
    return [
        package for package in metadata["packages"]
        if package["id"] in members and (package["publish"] is None or package["publish"])
    ]


def publish_layers(packages: list[dict]) -> list[list[str]]:
    """Return deterministic name@version batches using normal and build dependencies."""
    versions = {package["name"]: package["version"] for package in packages}
    if len(versions) != len(packages):
        raise ValueError("duplicate publishable crate names across workspaces")
    # Optional and target-specific dependencies still need to exist for a release.
    order = TopologicalSorter({
        package["name"]: sorted({
            dep["name"] for dep in package["dependencies"]
            if dep["kind"] != "dev" and dep["name"] in versions
        })
        for package in packages
    })
    try:
        order.prepare()
    except CycleError as error:
        raise ValueError(f"publish dependency cycle: {' -> '.join(error.args[1])}") from error
    layers = []
    while order.is_active():
        ready = sorted(order.get_ready())
        layers.append([f"{name}@{versions[name]}" for name in ready])
        order.done(*ready)
    return layers


def check_workspace(archive_dir: Path, packages: list[dict], *, core: bool = False) -> list[str]:
    errors = []
    for package in sorted(packages, key=lambda package: package["name"]):
        path = archive_dir / f"{package['name']}-{package['version']}.crate"
        try:
            if not path.is_file():
                raise ValueError(f"missing publishable archive: {path}")
            check_package_archive(path, package, licensed=core or package["name"] in LICENSED_KITS)
        except (OSError, ValueError) as error:
            errors.append(f"{package['name']}: {error}")
        else:
            print(f"Verified {path.name}")
    return errors


def check_package_archive(path: Path, package: dict, *, licensed: bool) -> None:
    crate_dir = Path(package["manifest_path"]).parent
    readme = package["readme"]
    expected = {}
    if licensed and (readme is None or crate_dir / readme != crate_dir / "README.md"):
        raise ValueError("readme must point to the crate's README.md")
    if readme is not None:
        source = Path(os.path.abspath(crate_dir / readme))
        entry = source.relative_to(crate_dir).as_posix() if source.is_relative_to(crate_dir) else source.name
        expected[entry] = source.read_bytes()
    if licensed:
        expected.update((name, (ROOT / name).read_bytes()) for name in LICENSES)
    check_assets = package["name"] == "fret-ui-assets"
    if check_assets:
        expected.update(registry_assets())
    entries = tuple(
        Path(target["src_path"]).relative_to(crate_dir).as_posix()
        for target in package["targets"]
        if {"test", "bench", "example"}.isdisjoint(target["kind"])
    )
    check_archive(path, expected, check_assets=check_assets, entry_files=entries)


def registry_assets() -> dict[str, bytes]:
    expected = {}
    for source_rel, embedded_dir in REGISTRIES:
        source = ROOT / "registries" / source_rel
        assets = [asset for asset in source.rglob("*") if asset.is_file()]
        if not assets:
            raise ValueError(f"missing source assets for {source_rel}")
        expected.update((f"assets/{embedded_dir}/{asset.relative_to(source).as_posix()}", asset.read_bytes())
                        for asset in assets)
    return expected


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    target_dir = os.environ.get("CARGO_TARGET_DIR")
    parser.add_argument(
        "archive_dir", nargs="?", type=Path, default=ROOT / (target_dir or "target") / "package",
        help="Cargo's root workspace archive directory",
    )
    parser.add_argument(
        "--kits-archive-dir", type=Path, default=ROOT / (target_dir or "kits/target") / "package",
        help="Cargo's companion workspace archive directory",
    )
    args = parser.parse_args()
    errors = []
    try:
        core = publishable_members("Cargo.toml")
        kits = publishable_members("kits/Cargo.toml")
        if not core and not kits:
            raise ValueError("expected at least one publishable workspace package")
        for index, layer in enumerate(publish_layers(core + kits), start=1):
            print(f"Publish layer {index}: {', '.join(layer)}")
        errors.extend(check_workspace(args.archive_dir, core, core=True))
        errors.extend(check_workspace(args.kits_archive_dir, kits))
    except (OSError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
        errors.append(str(error))
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
