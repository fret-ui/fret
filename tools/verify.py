#!/usr/bin/env python3
"""Run Fret's local verification presets using the commands from CI."""

import argparse
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KITS = ("--manifest-path", "kits/Cargo.toml")
FUZZ = ("--manifest-path", "fuzz/Cargo.toml")
TEST = ("cargo", "test", "--locked")
CHECK = ("cargo", "check", "--locked")
CLIPPY = ("cargo", "clippy", "--locked")
DENY_WARNINGS = ("--", "-D", "warnings")
WASM = ("--target", "wasm32-unknown-unknown")

WASM_CHECKS = (
    (*CHECK, *WASM, "-p", "fret", "--no-default-features",
     "--features", "core,render,data,base,wgpu,a11y,canvas,inspector,devtools,source"),
    (*CHECK, *WASM, "-p", "fret-syntax", "-p", "fret-loader", "-p", "fret-compiler", "-p", "fret-render",
     "-p", "fret-core", "-p", "fret-cpu", "-p", "fret-data", "-p", "fret-base", "-p", "fret-canvas",
     "-p", "fret-inspector", "-p", "fret-devtools", "-p", "fret-wgpu", "-p", "fret-a11y", "-p", "fret-driver"),
    (*CHECK, *WASM, "-p", "fret-wgpu", "--features", "vello"),
    (*CHECK, *WASM, "-p", "fret-wgpu", "--example", "embedded_3d_sandbox"),
    (*CHECK, *KITS, *WASM, "-p", "fret-datetime", "-p", "fret-dockspace", "-p", "fret-dopesheet", "-p", "fret-editor",
     "-p", "fret-editor-core", "-p", "fret-rich-doc", "-p", "fret-rich-editor", "-p", "fret-editor-ai", "-p", "fret-editor-diff", "-p", "fret-editor-lsp",
     "-p", "fret-game", "-p", "fret-graph",
     "-p", "fret-table", "-p", "fret-timeline", "-p", "fret-grid", "-p", "fret-fluent", "-p", "fret-tooling",
     "-p", "fret-ui-assets"),
    (*CHECK, *KITS, *WASM, "-p", "fret-editor-diff", "--features", "editor-view"),
    (*CHECK, *KITS, *WASM, "-p", "fret-rich-doc", "--no-default-features"),
    (*CHECK, *KITS, *WASM, "-p", "fret-editor-ai", "--no-default-features"),
    (*CHECK, *KITS, *WASM, "-p", "fret-rich-doc", "--features", "serde"),
    (*CHECK, *KITS, *WASM, "-p", "fret-editor-ai", "--features", "editor-view"),
    (*CHECK, *KITS, *WASM, "-p", "fret-editor-lsp", "--features", "editor-view"),
    (*CHECK, *KITS, *WASM, "-p", "fret-game", "--features", "graph"),
    (*CHECK, "--manifest-path", "site/wasm-demos/Cargo.toml", *WASM, "--all-targets"),
)

LINT_CHECKS = (
    (*CLIPPY, "--workspace", "--all-targets", *DENY_WARNINGS),
    (*CLIPPY, "-p", "fret-wgpu", "--all-targets", "--features", "vello", *DENY_WARNINGS),
    (*CLIPPY, "-p", "fret-host", "--all-targets", "--features", "vello", *DENY_WARNINGS),
    (*CLIPPY, "-p", "fret-core", "--features", "complex-scripts", *DENY_WARNINGS),
    (*CLIPPY, "-p", "fret-host", "--features", "complex-scripts", *DENY_WARNINGS),
    (*CLIPPY, *KITS, "--workspace", "--all-targets", *DENY_WARNINGS),
    (*CLIPPY, *FUZZ, "--all-targets", *DENY_WARNINGS),
    (*CHECK, *FUZZ, "--features", "fuzzing", "--bins"),
    (*CHECK, *KITS, "-p", "fret-cli", "--features", "gpu"),
    (*CHECK, "-p", "fret-host", "--no-default-features"),
)

GPU_CHECKS = (
    (*TEST, *KITS, "-p", "fret-rich-editor", "--features", "gpu-tests",
     "--test", "extensions_and_visuals", "gpu_rich_editor_parity"),
    (*TEST, "-p", "fret-wgpu", "--test", "pixel_tests"),
    (*TEST, "-p", "fret-wgpu", "--features", "vello", "--test", "vello_layer"),
    (*TEST, "-p", "fret-driver", "--lib"),
    (*TEST, "-p", "fret-wgpu", "--test", "wave5c_upload_scroll", "--test", "wave6_plan15a",
     "--test", "wave6_plan15c_wesl"),
    (*TEST, *KITS, "-p", "fret-ui-assets", "--features", "registry-goldens",
     "--test", "gpu_goldens",
     "--", "--nocapture"),
    (*TEST, *KITS, "-p", "fret-test", "--features", "golden",
     "--test", "golden", "--test", "external_widget", "--test", "stress_helios_breach",
     "--", "--nocapture"),
    (*TEST, *KITS, "-p", "fret-test", "--features", "golden", "--test", "suite",
     "--", "--ignored", "--exact", "stress_phantom_stage::phantom_stage_headless_pixels_show_the_slot_and_copy_boundary",
     "stress_pie_chaos::play_in_editor_preserves_gpu_glyph_residency"),
    (*TEST, *KITS, "-p", "fret-cli", "--features", "gpu", "--test", "preview",
     "phantom_renders_offscreen_around_the_unavailable_host_render_slot", "--", "--exact"),
)


def _normalize_wasm_checks(commands) -> set[tuple]:
    """Normalize cargo check wasm32 commands into comparable per-package records."""
    records: set[tuple] = set()
    for cmd in commands:
        if len(cmd) < 2 or cmd[:2] != ("cargo", "check"):
            continue
        # Pre-scan target first so unknown flags BEFORE `--target` are rejected
        # identically to flags AFTER `--target`.
        target = None
        for idx in range(2, len(cmd) - 1):
            if cmd[idx] == "--target":
                target = cmd[idx + 1]
        if target != "wasm32-unknown-unknown":
            continue
        manifest = ""
        locked = False
        no_default_features = False
        all_features = False
        all_targets = False
        features: list[str] = []
        examples: list[str] = []
        packages: list[str] = []
        i = 2
        while i < len(cmd):
            arg = cmd[i]
            if arg == "--locked":
                locked = True
                i += 1
            elif arg == "--no-default-features":
                no_default_features = True
                i += 1
            elif arg == "--all-features":
                all_features = True
                i += 1
            elif arg == "--all-targets":
                all_targets = True
                i += 1
            elif arg == "--manifest-path" and i + 1 < len(cmd):
                manifest = cmd[i + 1]
                i += 2
            elif arg == "--target" and i + 1 < len(cmd):
                i += 2
            elif arg in ("-p", "--package") and i + 1 < len(cmd):
                packages.append(cmd[i + 1])
                i += 2
            elif arg in ("--features", "-F") and i + 1 < len(cmd):
                for token in cmd[i + 1].replace(",", " ").split():
                    features.append(token)
                i += 2
            elif arg == "--example" and i + 1 < len(cmd):
                examples.append(cmd[i + 1])
                i += 2
            else:
                raise RuntimeError(f"Unsupported flag in WASM cargo check command: {arg!r} in {cmd!r}")
        feat_key = tuple(sorted(set(features)))
        ex_key = tuple(sorted(set(examples)))
        if packages:
            for pkg in packages:
                records.add((manifest, target, locked, pkg, no_default_features, all_features, feat_key, all_targets, ex_key))
        else:
            records.add((manifest, target, locked, None, no_default_features, all_features, feat_key, all_targets, ex_key))
    return records


def _extract_ci_cargo_checks(workflow: str) -> list[tuple[str, ...]]:
    commands: list[tuple[str, ...]] = []
    for raw_line in workflow.splitlines():
        line = raw_line.strip()
        if line.startswith("run: "):
            line = line[5:].strip()
        if line.startswith("cargo check "):
            commands.append(tuple(shlex.split(line)))
    return commands


def check_wasm_kits(local_checks=WASM_CHECKS) -> None:
    """Keep the full local wasm32 check matrix (packages, features, targets) aligned with CI."""
    workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
    ci = _normalize_wasm_checks(_extract_ci_cargo_checks(workflow))
    local = _normalize_wasm_checks(local_checks)
    if not ci or ci != local:
        raise RuntimeError(
            f"WASM check matrix mismatch.\n"
            f"  CI only:    {sorted(ci - local, key=str)}\n"
            f"  local only: {sorted(local - ci, key=str)}"
        )


def boundary_python() -> str:
    # The launcher supports Python 3.9+, and the boundary checker reads TOML with tomllib.
    if sys.version_info >= (3, 11):
        return sys.executable
    for name in ("python3", "python", "python3.14", "python3.13", "python3.12", "python3.11"):
        executable = shutil.which(name)
        if executable and subprocess.run(
            [executable, "-B", "-c", "import tomllib"], capture_output=True,
        ).returncode == 0:
            return executable
    raise RuntimeError("The crate boundary checks require a Python 3.11+ interpreter on PATH.")


def fast_checks() -> tuple[tuple[str, ...], ...]:
    python = boundary_python()
    return (
        ("cargo", "fmt", "--all", "--", "--check"),
        ("cargo", "fmt", *KITS, "--all", "--", "--check"),
        ("cargo", "fmt", *FUZZ, "--all", "--", "--check"),
        (python, "tools/check_boundaries.py"),
        (python, "-m", "unittest", "tools/test_check_boundaries.py"),
        (python, "tools/check_docs.py"),
    )


def native_checks() -> tuple[tuple[str, ...], ...]:
    nextest = shutil.which("cargo-nextest") is not None
    runner = ("cargo", "nextest", "run", "--locked") if nextest else TEST
    suites = runner if nextest else (*runner, "--tests")
    return (
        (*suites, "--workspace", "--exclude", "fret-wgpu"),
        (*suites, "-p", "fret-core", "--features", "complex-scripts"),
        (*runner, "-p", "fret-wgpu", "--lib"),
        (*TEST, "--doc", "--workspace"),
        (*TEST, "--no-run", "-p", "fret-wgpu", "--features", "vello"),
        (*suites, *KITS, "--workspace"),
        (*TEST, *KITS, "-p", "fret-lsp", "--test", "stdio"),
        (*runner, *KITS, "-p", "fret-test", "--features", "stateful", "--test", "stateful_t1"),
        (*TEST, "--doc", *KITS, "--workspace"),
        (*TEST, *FUZZ, "--test", "corpus"),
    )


def run(command: tuple[str, ...], **overrides: str) -> None:
    print(f"+ {shlex.join(command)}", flush=True)
    env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1", **overrides}
    subprocess.run(command, cwd=ROOT, env=env, check=True)


def run_checks(commands: tuple[tuple[str, ...], ...]) -> None:
    for command in commands:
        run(command)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    presets = parser.add_mutually_exclusive_group()
    for name, help_text in (
        ("fast", "Check formatting, crate boundaries and docs links (default)."),
        ("full", "Run fast checks, native root/kits/fuzz tests and wasm32 checks."),
        ("gpu", "Run the real-adapter GPU checks from CI."),
        ("pre-push", "Run full checks, Clippy and warning-free Rustdoc."),
    ):
        presets.add_argument(f"--{name}", dest="preset", action="store_const", const=name, help=help_text)
    parser.set_defaults(preset="fast")
    preset = parser.parse_args().preset

    try:
        check_wasm_kits()
        if preset == "gpu":
            run_checks(GPU_CHECKS)
        else:
            run_checks(fast_checks())
            if preset in ("full", "pre-push"):
                run_checks(native_checks())
                run_checks(WASM_CHECKS)
            if preset == "pre-push":
                run_checks(LINT_CHECKS)
                run(("cargo", "doc", "--locked", "--workspace", "--no-deps"), RUSTDOCFLAGS="-D warnings")
    except subprocess.CalledProcessError as error:
        return error.returncode if error.returncode > 0 else 128 - error.returncode
    except (OSError, RuntimeError) as error:
        print(error, file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        return 130
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
