#!/usr/bin/env python3
"""Classify pull request changes for the native and WASM CI jobs."""

from __future__ import annotations

import os
from pathlib import Path
import subprocess


def changed_paths(*revisions: str, cwd: Path | None = None) -> list[str]:
    output = subprocess.check_output(
        ["git", "diff", "--no-renames", "--name-only", "-z", *revisions, "--"], cwd=cwd,
    )
    return [os.fsdecode(path) for path in output.split(b"\0") if path]


def code_changed(paths: list[str]) -> bool:
    for path in paths:
        if path.startswith("site/wasm-demos/") or path in {
            "site/build_site.py",
            "site/verify_site.py",
            "site/assets/player.js",
        }:
            return True
        if path.startswith(("site/demos/", "site/components/")) and path.endswith((".fret", ".js", ".mjs")):
            return True
        if not (path.startswith(("docs/", "site/", "LICENSE-")) or path in {"README.md", "CHANGELOG.md"}):
            return True
    return not paths


def main() -> None:
    changed = True
    if base := os.environ.get("PR_BASE_SHA"):
        try:
            paths = changed_paths(f"{base}...HEAD")
        except (OSError, subprocess.CalledProcessError):
            print("Could not read the pull request diff. Running all CI jobs.")
        else:
            print(f"Changed files: {len(paths)}")
            changed = code_changed(paths)
    if not changed:
        print("Documentation and static site files changed. Skipping native and WASM build jobs.")
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(f"code_changed={str(changed).lower()}", file=output)


if __name__ == "__main__":
    main()
