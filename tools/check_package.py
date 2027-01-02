#!/usr/bin/env python3
"""Verify publish order and crate archives for the root and kits workspaces."""

from __future__ import annotations

import argparse
from collections import defaultdict
from collections.abc import Iterator
import gzip
from graphlib import CycleError, TopologicalSorter
import json
import os
from pathlib import Path, PurePosixPath
import posixpath
import re
import subprocess
import sys
import tarfile
import zlib

if __package__:
    from .check_boundaries import production_cfg, rust_groups, rust_tokens
else:
    from check_boundaries import production_cfg, rust_groups, rust_tokens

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
    "fret-rich-doc", "fret-rich-editor",
    "fret-datetime", "fret-dockspace", "fret-dopesheet", "fret-editor", "fret-editor-ai", "fret-editor-diff", "fret-editor-lsp", "fret-editor-treesitter", "tree-sitter-fret", "fret-fluent", "fret-game", "fret-graph", "fret-lsp",
    "fret-timeline", "fret-tooling", "fret-ui-assets",
}
CRATES_IO_SOURCE = "registry+https://github.com/rust-lang/crates.io-index"
VERSION_COMPARATOR = re.compile(
    r"(>=|<=|[<>=~^])?\s*(\d+(?:\.(?:\d+|[xX*])){0,2})"
    r"(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?"
)


def test_or_support_cfg(tokens: list[str]) -> bool | None:
    """Evaluate a cfg predicate with test=false and feature="test-support"=false."""
    if tokens == ["test"] or tokens == ["feature", "=", '"test-support"']:
        return False
    if len(tokens) < 3 or tokens[1] != "(" or tokens[-1] != ")":
        return None
    depth = 0
    start = 2
    values = []
    for index in range(start, len(tokens) - 1):
        token = tokens[index]
        if token == "," and depth == 0:
            values.append(test_or_support_cfg(tokens[start:index]))
            start = index + 1
        depth += (token == "(") - (token == ")")
    if start < len(tokens) - 1:
        values.append(test_or_support_cfg(tokens[start:-1]))
    if tokens[0] == "not" and len(values) == 1:
        return None if values[0] is None else not values[0]
    if tokens[0] == "all":
        return False if False in values else (True if all(v is True for v in values) else None)
    if tokens[0] == "any":
        return True if True in values else (False if all(v is False for v in values) else None)
    return None


def module_children(
    source: str,
    sources: dict[PurePosixPath, bytes],
    module_dir: PurePosixPath,
    path_dir: PurePosixPath,
    test_only: bool,
    unresolved: list[str] | None = None,
) -> Iterator[tuple[PurePosixPath, PurePosixPath, bool]]:
    """Resolve out-of-line module declarations, including those inside inline modules."""
    tokens = [token for token, _ in rust_tokens(source)]
    groups = rust_groups(tokens)

    def attributes(index: int, marker: list[str]) -> tuple[int, bool, str | None]:
        test_guard = False
        override = None
        while tokens[index:index + len(marker)] == marker:
            bracket = index + len(marker) - 1
            end = groups.get(bracket)
            if end is None:
                break
            attr = tokens[bracket + 1:end]
            if attr[:2] == ["cfg", "("] and ("test" in attr or '"test-support"' in attr):
                test_guard |= test_or_support_cfg(attr[2:-1]) is False
            if len(attr) == 3 and attr[:2] == ["path", "="]:
                if literal := re.fullmatch(r'(?:r?#*)"(.*)"#*', attr[2], re.DOTALL):
                    override = literal[1]
            index = end + 1
        return index, test_guard, override

    def walk(
        start: int, end: int, module_dir: PurePosixPath, path_dir: PurePosixPath, test_only: bool,
    ) -> Iterator[tuple[PurePosixPath, PurePosixPath, bool]]:
        index, inner_test, _ = attributes(start, ["#", "!", "["])
        test_only |= inner_test
        while index < end:
            index, item_test, override = attributes(index, ["#", "["])
            head = index
            if tokens[head:head + 1] == ["pub"]:
                head += 1
                if tokens[head:head + 1] == ["("]:
                    head = groups.get(head, end) + 1
            if head + 2 < end and tokens[head] == "mod":
                name, terminator = tokens[head + 1:head + 3]
                body = head + 2
                explicit = PurePosixPath(posixpath.normpath(path_dir / override)) if override is not None else None
                if terminator == ";":
                    candidates = (explicit,) if explicit is not None else (
                        module_dir / f"{name}.rs", module_dir / name / "mod.rs",
                    )
                    matches = [path for path in candidates if path in sources]
                    if not matches and unresolved is not None:
                        unresolved.append(" or ".join(map(str, candidates)))
                    if len(matches) == 1:
                        path = matches[0]
                        if explicit is not None or path.name == "mod.rs":
                            child_dir = path.parent
                        else:
                            child_dir = path.with_suffix("")
                        yield path, child_dir, test_only or item_test
                    index = body + 1
                    continue
                if terminator == "{" and body in groups:
                    child_dir = explicit if explicit is not None else module_dir / name
                    yield from walk(body + 1, groups[body], child_dir, child_dir, test_only or item_test)
                    index = groups[body] + 1
                    continue
            # Skip function bodies, macro arguments, and other non-module token groups.
            index = groups.get(index, index) + 1

    yield from walk(0, len(tokens), module_dir, path_dir, test_only)


def test_module_files(sources: dict[PurePosixPath, bytes], entry_files: tuple[str, ...], unresolved: list[str]) -> set[PurePosixPath]:
    entries = [PurePosixPath(name) for name in entry_files]
    pending = [(path, path.parent, False) for path in entries if path in sources]
    seen = set()
    production = set()
    tests = set()
    while pending:
        module = pending.pop()
        if module in seen:
            continue
        seen.add(module)
        path, module_dir, test_only = module
        (tests if test_only else production).add(path)
        source = sources[path].decode("utf-8")
        pending.extend(module_children(source, sources, module_dir, path.parent, test_only, unresolved))
    return tests - production


def check_archive(
    path: Path,
    expected: dict[str, bytes],
    *,
    check_assets: bool = False,
    allow_test_support_module: bool = False,
    entry_files: tuple[str, ...] = ("src/lib.rs",),
    build_files: tuple[str, ...] = (),
) -> None:
    root = PurePosixPath(path.stem)
    required = {"Cargo.toml", *entry_files, *build_files, *expected}
    if check_assets:
        required.add("build.rs")
    found: set[str] = set()
    test_files: set[PurePosixPath] = set()
    sources: dict[PurePosixPath, bytes] = {}
    try:
        with gzip.open(path, "rb") as compressed:
            with tarfile.open(fileobj=compressed, mode="r|") as archive:
                for member in archive:
                    member_path = PurePosixPath(member.name)
                    if not member_path.is_relative_to(root) or ".." in member_path.parts:
                        raise ValueError(f"{path.name}: invalid archive path: {member.name}")
                    relative = member_path.relative_to(root)
                    in_source = relative.parts[:1] == ("src",)
                    parent_dirs = relative.parts[:-1]
                    no_other_test_dirs = (TEST_DIRECTORIES - {"tests"}).isdisjoint(relative.parts)
                    if (
                        member.isdir()
                        and in_source
                        and relative.parts[-1] == "tests"
                        and no_other_test_dirs
                    ):
                        continue
                    in_src_tests_rs = (
                        in_source
                        and member.isfile()
                        and relative.suffix == ".rs"
                        and "tests" in parent_dirs[1:]
                        and no_other_test_dirs
                    )
                    is_test_file = (
                        relative.name in {"tests.rs", "test_support.rs"}
                        or relative.name.endswith("_tests.rs")
                        or in_src_tests_rs
                    )
                    if (
                        (is_test_file and not (in_source and member.isfile()))
                        or (not in_src_tests_rs and not TEST_DIRECTORIES.isdisjoint(relative.parts))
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
                    rust_source = relative.suffix == ".rs" and member.isfile()
                    if name not in expected and not rust_source:
                        continue
                    with archive.extractfile(member) as payload:
                        content = payload.read()
                    if name in expected and content != expected[name]:
                        raise ValueError(f"{path.name}: {name} does not match the source bytes")
                    if rust_source:
                        if relative in sources:
                            raise ValueError(f"{path.name}: duplicate Rust source: {relative}")
                        sources[relative] = content
            # Tar's end marker precedes the gzip trailer. Read through it to validate CRC and size.
            while compressed.read(64 * 1024):
                pass
    except (EOFError, OSError, tarfile.TarError, zlib.error) as error:
        raise ValueError(f"{path.name}: invalid archive: {error}") from error
    unresolved = []
    allowed = test_module_files(sources, entry_files, unresolved)
    if test_files:
        if allow_test_support_module:
            pending = [(PurePosixPath(name), PurePosixPath(name).parent) for name in entry_files if PurePosixPath(name) in sources]
            seen = set()
            while pending:
                mod_path, mod_dir = pending.pop()
                if mod_path in seen:
                    continue
                seen.add(mod_path)
                if mod_path.name == "test_support.rs":
                    allowed.add(mod_path)
                source = sources[mod_path].decode("utf-8")
                for child_path, child_dir, _ in module_children(source, sources, mod_dir, mod_path.parent, False):
                    pending.append((child_path, child_dir))
        stray = sorted(test_files - allowed)
        if stray:
            raise ValueError(f"{path.name}: test path included: {', '.join(map(str, stray))}")
    if unresolved:
        raise ValueError(f"{path.name}: unresolved Rust module: {', '.join(unresolved)}")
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


def companion_members() -> list[dict]:
    """The C grammar has its own workspace and ships alongside the editor kit."""
    return publishable_members("kits/Cargo.toml") + publishable_members("editors/tree-sitter-fret/Cargo.toml")


def prerelease_key(pre: str) -> tuple:
    identifiers = tuple((0, int(part)) if part.isdigit() else (1, part) for part in pre.split("."))
    return not pre, identifiers


def version_matches(version: str, requirement: str) -> bool:
    """Match Cargo's normalized semver requirements against a package version."""
    number, _, pre = version.split("+", 1)[0].partition("-")
    version_parts = tuple(map(int, number.split(".")))
    if requirement in {"*", "x", "X"}:
        return not pre
    prerelease_allowed = not pre
    for comparator in requirement.split(","):
        match = VERSION_COMPARATOR.fullmatch(comparator.strip())
        if match is None:
            raise ValueError(f"invalid Cargo version requirement: {requirement!r}")
        operator, number, bound_pre = match.groups()
        parts = number.split(".")
        bound = tuple(int(part) for part in parts if part.isdigit())
        wildcard = len(parts) != len(bound)
        bound_pre = bound_pre or ""
        prefix = version_parts[:len(bound)]
        # An incomplete comparator compares only the version prefix.
        current = (prefix, prerelease_key(pre) if len(bound) == 3 else ())
        limit = (bound, prerelease_key(bound_pre) if len(bound) == 3 else ())
        exact = prefix == bound and pre == bound_pre
        if wildcard or operator == "=":
            matches = exact
        elif operator in {">", ">="}:
            matches = current > limit or (operator == ">=" and exact)
        elif operator in {"<", "<="}:
            matches = current < limit or (operator == "<=" and exact)
        else:
            # Tilde fixes major and minor. Caret fixes through the first nonzero part.
            width = 2 if operator == "~" else next(
                (index for index, part in enumerate(bound, start=1) if part), len(bound),
            )
            matches = current >= limit and prefix[:width] == bound[:width]
        if not matches:
            return False
        prerelease_allowed |= bool(bound_pre) and version_parts == bound
    return prerelease_allowed


def registry_source(source: str | None) -> str | None:
    if source == "sparse+https://index.crates.io/":
        return CRATES_IO_SOURCE
    if source and source.startswith(("registry+", "sparse+")):
        return source
    return None


def publish_layers(packages: list[dict]) -> list[list[str]]:
    """Return deterministic name@version batches using normal and build dependencies."""
    labels = {pkg["id"]: f"{pkg['name']}@{pkg['version']}" for pkg in packages}
    by_manifest = {Path(pkg["manifest_path"]).resolve(): pkg["id"] for pkg in packages}
    by_registry = defaultdict(list)
    for pkg in packages:
        source = registry_source(pkg["source"])
        # Local workspace members have no source in metadata and publish to crates.io by default.
        if pkg["source"] is None and (pkg["publish"] is None or "crates-io" in pkg["publish"]):
            source = CRATES_IO_SOURCE
        if source is not None:
            by_registry[source, pkg["name"]].append(pkg)

    graph = {}
    for pkg in packages:
        edges = set()
        # Optional and target-specific dependencies still need to exist for a release.
        for dep in pkg["dependencies"]:
            if dep["kind"] == "dev":
                continue
            if dep_path := dep.get("path"):
                manifest = (Path(dep_path) / "Cargo.toml").resolve()
                if member := by_manifest.get(manifest):
                    edges.add(member)
            else:
                source = registry_source(dep["source"])
                edges.update(
                    candidate["id"] for candidate in by_registry.get((source, dep["name"]), ())
                    if version_matches(candidate["version"], dep["req"])
                )
        graph[pkg["id"]] = sorted(edges)

    order = TopologicalSorter(graph)
    try:
        order.prepare()
    except CycleError as error:
        cycle = " -> ".join(labels[member] for member in error.args[1])
        raise ValueError(f"publish dependency cycle: {cycle}") from error
    layers = []
    while order.is_active():
        ready = order.get_ready()
        layers.append(sorted(labels[member] for member in ready))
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
    local_readme = crate_dir / "README.md"
    if readme is None or crate_dir / readme != local_readme:
        raise ValueError("readme must point to the crate's README.md")
    expected = {"README.md": local_readme.read_bytes()}
    if package["name"] == "fret":
        expected["src/lib.rs"] = (crate_dir / "src/lib.rs").read_bytes()
    if package["name"] == "tree-sitter-fret":
        expected["THIRD-PARTY-NOTICES"] = (crate_dir / "THIRD-PARTY-NOTICES").read_bytes()
        for pattern in ("src/*.c", "src/node-types.json", "src/tree_sitter/*.h", "queries/*.scm"):
            for source in crate_dir.glob(pattern):
                expected[source.relative_to(crate_dir).as_posix()] = source.read_bytes()
    if package["name"] == "fret-editor":
        for example in ("examples/rich_document.rs", "examples/rich_document/host.rs"):
            expected[example] = (crate_dir / example).read_bytes()
    if licensed:
        expected.update((name, (ROOT / name).read_bytes()) for name in LICENSES)
    check_assets = package["name"] == "fret-ui-assets"
    if check_assets:
        expected.update(registry_assets())
    entries = []
    build_files = []
    for target in package["targets"]:
        kind = target["kind"]
        if {"test", "bench", "example"}.isdisjoint(kind):
            source = Path(target["src_path"]).relative_to(crate_dir).as_posix()
            (build_files if "custom-build" in kind else entries).append(source)
    check_archive(
        path,
        expected,
        check_assets=check_assets,
        allow_test_support_module=package["name"] == "fret-test",
        entry_files=tuple(entries),
        build_files=tuple(build_files),
    )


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
        kits = companion_members()
        if not core and not kits:
            raise ValueError("expected at least one publishable workspace package")
        if not any(package["name"] == "fret" for package in core):
            errors.append("expected the publishable fret facade in the root workspace")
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
