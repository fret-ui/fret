#!/usr/bin/env python3
"""Synchronize official Fret registries into embedded kit assets and generated bindings.

Eliminates repetitive manual steps after editing `registries/*`:
1. Removes stale `.fret-transaction.lock` files left behind by `fret fmt`.
2. Mirrors every file under `registries/{fret-ui-app,fret-ui-studio,fret-ui-icons,
   fret-ui-game,recipes/hud,stories}` byte-for-byte into `kits/fret-ui-assets/assets/`
   (pruning deleted files).
3. Regenerates `crates/fret-host/examples/table_showcase/bindings.rs` via
   `FRET_SYNC_BINDINGS=1` whenever `@fret_ui/app`'s exported schema hash changes.

Run with `--check` to verify parity without mutating files.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
MIRRORS: tuple[tuple[str, str], ...] = (
    ("registries/fret-ui-app", "kits/fret-ui-assets/assets/fret-ui-app"),
    ("registries/fret-ui-studio", "kits/fret-ui-assets/assets/fret-ui-studio"),
    ("registries/fret-ui-icons", "kits/fret-ui-assets/assets/fret-ui-icons"),
    ("registries/fret-ui-game", "kits/fret-ui-assets/assets/fret-ui-game"),
    ("registries/recipes/hud", "kits/fret-ui-assets/assets/fret-ui-hud"),
    ("registries/stories", "kits/fret-ui-assets/assets/fret-ui-stories"),
)
LOCKFILE_NAME = ".fret-transaction.lock"


def collect_files(root: Path) -> dict[Path, Path]:
    files: dict[Path, Path] = {}
    if not root.exists():
        return files
    for path in sorted(root.rglob("*")):
        if not path.is_file():
            continue
        if path.name == LOCKFILE_NAME:
            continue
        files[path.relative_to(root)] = path
    return files


def clean_lockfiles(check: bool) -> list[Path]:
    found: list[Path] = []
    for src_rel, dst_rel in MIRRORS:
        for base in (ROOT / src_rel, ROOT / dst_rel):
            if not base.exists():
                continue
            for lock in sorted(base.rglob(LOCKFILE_NAME)):
                found.append(lock)
                if not check:
                    lock.unlink()
    return found


def sync_mirrors(check: bool) -> tuple[int, int, list[str]]:
    copied = 0
    deleted = 0
    drift: list[str] = []
    for src_rel, dst_rel in MIRRORS:
        src_root = ROOT / src_rel
        dst_root = ROOT / dst_rel
        src_files = collect_files(src_root)
        dst_files = collect_files(dst_root)

        for rel, src_path in src_files.items():
            dst_path = dst_root / rel
            src_bytes = src_path.read_bytes()
            if dst_path.is_file() and dst_path.read_bytes() == src_bytes:
                continue
            drift.append(f"sync {src_rel}/{rel.as_posix()} -> {dst_rel}/{rel.as_posix()}")
            if not check:
                dst_path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(src_path, dst_path)
                copied += 1

        for rel, dst_path in dst_files.items():
            if rel in src_files:
                continue
            drift.append(f"delete {dst_rel}/{rel.as_posix()}")
            if not check:
                dst_path.unlink()
                deleted += 1
    return copied, deleted, drift


def sync_bindings(check: bool, target_dir: str | None) -> int:
    env = os.environ.copy()
    env.setdefault("CARGO_NET_OFFLINE", "true")
    if target_dir:
        env["CARGO_TARGET_DIR"] = target_dir
    if not check:
        env["FRET_SYNC_BINDINGS"] = "1"
    else:
        env.pop("FRET_SYNC_BINDINGS", None)

    cmd = [
        "cargo",
        "test",
        "--manifest-path",
        "kits/Cargo.toml",
        "-p",
        "fret-bindgen",
        "--test",
        "suite",
        "showcase",
    ]
    result = subprocess.run(cmd, cwd=ROOT, env=env)
    return result.returncode


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify mirror parity, zero lockfiles, and fresh bindings without writing.",
    )
    parser.add_argument(
        "--skip-bindings",
        action="store_true",
        help="Skip running fret-bindgen showcase bindings sync/check.",
    )
    parser.add_argument(
        "--kits-target-dir",
        default=None,
        help="Optional CARGO_TARGET_DIR for the kits workspace bindings check.",
    )
    args = parser.parse_args()

    locks = clean_lockfiles(args.check)
    copied, deleted, drift = sync_mirrors(args.check)

    if args.check:
        if locks:
            for lock in locks:
                print(f"stale lockfile: {lock.relative_to(ROOT)}", file=sys.stderr)
        if drift:
            for item in drift:
                print(f"mirror drift: {item}", file=sys.stderr)
        if locks or drift:
            return 1
        print("Registry mirrors and lockfile hygiene: OK")
    else:
        print(
            f"Registry sync complete: {copied} copied, {deleted} deleted, {len(locks)} lockfiles cleaned."
        )

    if not args.skip_bindings:
        rc = sync_bindings(args.check, args.kits_target_dir)
        if rc != 0:
            return rc
        print("Generated bindings (table_showcase): OK")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
