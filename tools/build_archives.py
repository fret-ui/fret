#!/usr/bin/env python3
"""Package each publishable crate with exactly its local, versioned dependencies."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import subprocess

if __package__:
    from .check_package import ROOT, publishable_members
else:
    from check_package import ROOT, publishable_members


def patches(package: dict) -> list[str]:
    # Cargo rewrites direct dependencies in a published manifest to registry
    # dependencies. Path-only dev dependencies disappear during normalization.
    paths = {
        dep["name"]: dep["path"] for dep in package["dependencies"]
        if dep.get("path") and not (dep["kind"] == "dev" and dep["req"] == "*")
    }
    return [f'patch.crates-io.{name}.path={json.dumps(path)}' for name, path in sorted(paths.items())]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", type=Path)
    parser.add_argument("--allow-dirty", action="store_true")
    args = parser.parse_args()
    for manifest, directory in [
        ("Cargo.toml", "ci-package"),
        ("editors/tree-sitter-fret/Cargo.toml", "ci-package-kits"),
        ("kits/Cargo.toml", "ci-package-kits"),
    ]:
        for package in publishable_members(manifest):
            command = ["cargo", "package", "--manifest-path", manifest, "--locked", "--no-verify",
                       "--target-dir", str(args.target / directory), "-p", package["name"]]
            if args.allow_dirty:
                command.append("--allow-dirty")
            for patch in patches(package):
                command.extend(["--config", patch])
            subprocess.run(command, cwd=ROOT, check=True)


if __name__ == "__main__":
    main()
