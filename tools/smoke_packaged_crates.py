#!/usr/bin/env python3
"""Build and run independent consumers of the unpacked Fret .crate archives."""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, TimeoutError as ReadTimeout
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tarfile
import tempfile
from time import monotonic
import tomllib

from check_package import companion_members, publishable_members

DIRECT_DEPS = (
    "fret-base", "fret-core", "fret-data", "fret-dockspace", "fret-grid", "fret-host",
    "fret-render", "fret-table", "fret-test", "fret-tooling", "fret-ui-assets",
)
DIRECT_FEATURES = {
    "fret-host": ["hot-reload"],
    "fret-test": ["surface-audit"],
    "fret-ui-assets": ["embedded-fonts"],
}
LIBRARY_KINDS = {"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"}
ACTIONS = {
    "app": {
        "FretUiAppCommandExportJpeg", "FretUiAppCommandExportPng", "GalleryApply",
        "GalleryConfirmApply", "GalleryConfirmCancel", "GalleryConfirmOpen",
        "GalleryExport", "GalleryExportCancel", "GalleryExportConfirm", "GalleryMenuSelect",
        "GalleryMotionPlay", "GalleryMotionReverse", "GalleryMotionSample", "GalleryMotionStep",
        "GalleryPasswordSubmit", "GalleryToastPreview",
        "ShowcasePaletteDismiss", "ShowcasePaletteOpen", "ShowcasePalettePick",
    },
    # Studio's Gallery exports preview search/tint and outliner row actions.
    "studio": {
        "StudioGalleryPreviewSearch",
        "StudioGalleryTintChannel",
        "StudioGalleryTintSave",
        "StudioGalleryTintClose",
        "StudioGalleryTintOpen",
        "StudioOutlinerLayer",
        "StudioOutlinerLock",
        "StudioOutlinerVisibility",
    },
}


def unpack(path: Path, destination: Path) -> Path:
    root = PurePosixPath(path.stem)
    package = destination / root
    with tarfile.open(path, "r:gz") as archive:
        for member in archive:
            name = PurePosixPath(member.name)
            if not name.is_relative_to(root) or ".." in name.parts or any(c in member.name for c in "\\:"):
                raise ValueError(f"{path.name}: unsafe member {member.name!r}")
            target = destination / name
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
            elif member.isfile() and name != root:
                target.parent.mkdir(parents=True, exist_ok=True)
                with archive.extractfile(member) as source, target.open("xb") as output:
                    shutil.copyfileobj(source, output)
            else:
                raise ValueError(f"{path.name}: expected a regular file or directory: {member.name}")
    return package


def format_toml_value(value: object) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return str(value)
    if isinstance(value, str):
        return json.dumps(value)
    if isinstance(value, list):
        return "[" + ", ".join(format_toml_value(item) for item in value) + "]"
    if isinstance(value, dict):
        items = ", ".join(f"{key} = {format_toml_value(val)}" for key, val in value.items())
        return "{ " + items + " }"
    raise TypeError(f"unsupported TOML patch value: {value!r}")


def external_crates_io_patches(packages: dict[str, tuple[str, str]]) -> list[str]:
    repo_manifest = Path(__file__).resolve().parent.parent / "Cargo.toml"
    manifest = tomllib.loads(repo_manifest.read_text(encoding="utf-8"))
    raw_patches = manifest.get("patch", {}).get("crates-io", {})
    forwarded = []
    for name, spec in sorted(raw_patches.items()):
        if name in packages:
            continue
        forwarded.append(f"{name} = {format_toml_value(spec)}")
    return forwarded


def workspace(root: Path, core: Path, kits: Path) -> list[dict]:
    manifests = [(core, publishable_members("Cargo.toml")), (kits, companion_members())]
    packages = {}
    for archive_dir, members in manifests:
        for pkg in members:
            name, version = pkg["name"], pkg["version"]
            if name in packages:
                raise ValueError(f"duplicate publishable crate name: {name}")
            path = unpack(archive_dir / f"{name}-{version}.crate", root / "unpacked")
            packages[name] = (version, path.relative_to(root).as_posix())

    members = [path for _, path in packages.values()]
    dependencies = []
    for name in DIRECT_DEPS:
        options = [f'version = "={packages[name][0]}"', 'default-features = false']
        if name in DIRECT_FEATURES:
            options.append(f"features = {json.dumps(DIRECT_FEATURES[name])}")
        dependencies.append(f"{name} = {{ {', '.join(options)} }}")
    patches = [f'{name} = {{ path = {json.dumps(path)} }}' for name, (_, path) in sorted(packages.items())]
    patches.extend(external_crates_io_patches(packages))
    (root / "Cargo.toml").write_text("\n".join([
        '[package]', 'name = "fret-packaged-smoke"', 'version = "0.0.0"', 'edition = "2024"',
        '[workspace]', 'resolver = "2"', f"members = {json.dumps(members)}",
        '[profile.dev]', 'debug = 0',
        '[profile.dev.package."*"]', 'opt-level = 2', 'debug = 0',
        '[profile.dev.package.taffy]', 'opt-level = 3',
        '[dependencies]', *dependencies, '[patch.crates-io]', *patches, '',
    ]), encoding="utf-8")
    host_lock = root / packages["fret-host"][1] / "Cargo.lock"
    shutil.copyfile(host_lock, root / "Cargo.lock")
    shutil.copytree(Path(__file__).with_name("packaged_smoke"), root / "src" / "bin")
    return sorted((pkg for _, members in manifests for pkg in members), key=lambda pkg: pkg["name"])


def smoke(root: Path, mode: str, packages: list[dict]) -> None:
    target_dir = root / os.environ.get("CARGO_TARGET_DIR", "target")

    def cargo(*args: str, capture: bool = False, stdin: str | bytes | None = None) -> str | None:
        command, *arguments = args
        # Inherit RUSTUP_TOOLCHAIN from CI even when cwd is outside the checkout.
        result = subprocess.run(
            ["cargo", command, "--target-dir", target_dir, *arguments],
            cwd=root, check=True, text=not isinstance(stdin, bytes), stdout=subprocess.PIPE if capture else None,
            input=stdin,
        )
        return result.stdout.decode("utf-8") if isinstance(result.stdout, bytes) else result.stdout

    assert not (root / "registries").exists()
    cargo("check", "--workspace", "--lib", "--bins")
    # Check cfg(test) modules and dev dependencies from the published host sources.
    cargo("check", "-p", "fret-host", "--lib", "--tests")
    # A workspace build can compile a crate with features enabled only by another member.
    for package in packages:
        name = f"{package['name']}@{package['version']}"
        kinds = {kind for target in package["targets"] for kind in target["kind"]}
        targets = []
        if not LIBRARY_KINDS.isdisjoint(kinds):
            targets.append("--lib")
        if "bin" in kinds:
            targets.append("--bins")
        if not targets:
            raise ValueError(f"{name}: no library or binary target to check")
        print(f"Checking packaged {name} on its own", flush=True)
        cargo("check", "-p", name, *targets)
        features = package["features"]
        if features:
            isolated = ("check", "-p", name, *targets, "--no-default-features")
            cargo(*isolated)
            for feature in ("backend-cpu", "backend-wgpu", "system-fonts", "embedded-fonts", "hot-reload",
                            "surface-audit", "cpu-golden", "stateful", "vello", "serde"):
                if feature in features:
                    cargo(*isolated, "--features", feature)
            cargo("check", "-p", name, *targets, "--all-features")
    docs = cargo("run", "--quiet", "-p", "fret-cli", "--bin", "fret", "--", "docs", "select", capture=True)
    if not docs or "data-active" not in docs or "Minimal Skin" not in docs:
        raise ValueError("packaged CLI could not query the shared control schema")
    with tempfile.TemporaryDirectory(prefix="docs-", dir=root) as sandbox:
        blocks = docs.split("## Minimal Skin", 1)[1].split("```fret\n")[1:]
        if not blocks:
            raise ValueError("packaged CLI docs did not include a Fret example")
        for index, block in enumerate(blocks):
            source, close, _ = block.partition("```")
            if not close or not source.startswith("@fret(1)\n"):
                raise ValueError("packaged CLI docs contain an invalid Fret code block")
            example = Path(sandbox) / f"example-{index}.fret"
            example.write_text(source, encoding="utf-8")
            cargo("run", "--quiet", "-p", "fret-cli", "--bin", "fret", "--", "check", str(example))
    cargo("build", "-p", "fret-lsp", "--bin", "fret-lsp")
    executable = "fret-lsp.exe" if os.name == "nt" else "fret-lsp"
    verify_lsp(target_dir / "debug" / executable, root)
    print("Packaged fret-lsp stdio smoke passed", flush=True)
    with tempfile.TemporaryDirectory(prefix="mcp-", dir=root) as sandbox:
        project = Path(sandbox)
        entry = project / "entry.fret"
        source = '''@fret(1)

state caption: String = "Original"

export component Main() {
    text(caption, a11y_label: caption)
}
'''
        entry.write_text(source, encoding="utf-8")
        baseline_report = cargo(
            "run", "--quiet", "-p", "fret-cli", "--bin", "fret", "--",
            "patch", str(entry), "--root", str(project), "--format=json", capture=True,
        )
        baseline = json.loads(baseline_report or "{}")["baseline"]
        responses = cargo(
            "run", "--quiet", "-p", "fret-cli", "--bin", "fret", "--",
            "mcp", "--workspace", str(project), "--allow-add", capture=True,
            stdin=mcp_requests(root / "Cargo.toml", baseline),
        )
        verify_mcp(responses or "")
        if entry.read_text(encoding="utf-8") != source:
            raise ValueError("packaged MCP patched the entry on disk")
    cargo("test", "-p", "fret-data", "-p", "fret-grid", "--lib")
    if mode != "fs-only":
        cargo("run", "--bin", "builtin")
        for registry, expected in ACTIONS.items():
            code = cargo("run", "--quiet", "-p", "fret-cli", "--bin", "fret", "--", "bindgen",
                         "--builtin", "--entry", "Gallery", f"@fret_ui/{registry}/src/gallery.fret", capture=True)
            # Compile against the consumer manifest, with no workspace dev dependencies.
            (root / "src" / "lib.rs").write_text(code, encoding="utf-8")
            cargo("check", "-p", "fret-packaged-smoke", "--lib")
            _, marker, tail = code.partition("pub enum Action {")
            body, closing, _ = tail.partition("\n}")
            if not marker or not closing:
                raise ValueError(f"{registry} Gallery is missing its Action enum")
            variants = [line.strip().removesuffix(",").split("(", 1)[0] for line in body.strip().splitlines()]
            if sorted(variants) != sorted(expected):
                raise ValueError(f"{registry} Gallery Action enum: expected {sorted(expected)}, got {variants}")
            print(f"Verified {registry} Gallery action enum ({len(variants)} variants)", flush=True)
    if mode == "builtin-only":
        cargo("build", "--bin", "fs_overlay")
    else:
        cargo("run", "--bin", "fs_overlay")


def verify_lsp(binary: Path, root: Path) -> None:
    deadline = monotonic() + 15
    with ThreadPoolExecutor(max_workers=1) as reader, subprocess.Popen(
        [binary], cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
    ) as server:
        def send(method: str, **fields) -> None:
            body = json.dumps({"jsonrpc": "2.0", "method": method, **fields}).encode("utf-8")
            server.stdin.write(f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body)
            server.stdin.flush()

        def read() -> dict:
            header = server.stdout.readline()
            name, _, value = header.partition(b":")
            if name.lower() != b"content-length" or server.stdout.readline() != b"\r\n":
                raise ValueError(f"packaged LSP returned an invalid frame header: {header!r}")
            size = int(value)
            return json.loads(server.stdout.read(size))

        def response() -> dict:
            return reader.submit(read).result(timeout=max(0, deadline - monotonic()))

        try:
            send("initialize", id=1, params={"capabilities": {}})
            initialized = response()
            result = initialized.get("result", {})
            if (initialized.get("id") != 1
                    or result.get("serverInfo", {}).get("name") != "fret-lsp"
                    or result.get("capabilities", {}).get("positionEncoding") != "utf-16"):
                raise ValueError(f"packaged LSP did not initialize: {initialized}")
            send("initialized", params={})
            uri = (root / "probe.fret").resolve().as_uri()

            def diagnostics(version: int, invalid: bool) -> None:
                while True:
                    message = response()
                    params = message.get("params", {})
                    if (message.get("method") == "textDocument/publishDiagnostics"
                            and params.get("uri") == uri and params.get("version") == version):
                        issues = params["diagnostics"]
                        if (not invalid and issues) or (invalid and not any(d["severity"] == 1 for d in issues)):
                            raise ValueError(f"unexpected diagnostics for edit {version}: {issues}")
                        return

            prefix = 'export component Main() { text("\U0001f680"); '
            offset = len(prefix.encode("utf-16-le")) // 2
            send("textDocument/didOpen", params={"textDocument": {
                "uri": uri, "languageId": "fret", "version": 1, "text": "@fret(1)\n" + prefix + "row(); }"}})
            diagnostics(1, False)
            for version, tag in ((2, "zzz"), (3, "row")):
                send("textDocument/didChange", params={
                    "textDocument": {"uri": uri, "version": version},
                    "contentChanges": [{"text": tag, "range": {
                        "start": {"line": 1, "character": offset},
                        "end": {"line": 1, "character": offset + 3}}}]})
                diagnostics(version, version == 2)
            send("shutdown", id=2)
            shutdown = response()
            if shutdown != {"jsonrpc": "2.0", "id": 2, "result": None}:
                raise ValueError(f"packaged LSP did not shut down: {shutdown}")
            send("exit")
            status = server.wait(timeout=max(0, deadline - monotonic()))
            if status != 0:
                raise ValueError(f"packaged LSP exited with status {status}")
        except (ReadTimeout, subprocess.TimeoutExpired) as error:
            raise ValueError("packaged LSP lifecycle exceeded 15 seconds") from error
        finally:
            if server.poll() is None:
                server.kill()


def mcp_requests(outside: Path, baseline: str) -> str:
    tools = [
        ("check", {"path": "entry.fret"}),
        ("docs", {"symbol": "select"}),
        ("patch_sandbox", {"entry": "entry.fret", "ops": {
            "protocol": 1, "baseline": baseline, "ops": [{
                "op": "UpdateState",
                "target": {"document": "entry.fret", "owner": "$module", "kind": "module"},
                "name": "caption",
                "expect": {"presence": "present", "declaration": 'state caption: String = "Original"'},
                "replacement": 'state caption: String = "Packaged preview"',
            }],
        }}),
        ("preview_check", {"entry": "entry.fret"}),
        ("add", {"recipe": "@fret_ui/icons"}),
        ("check", {"path": str(outside)}),
    ]
    requests = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/list"},
    ]
    requests.extend(
        {"id": index, "method": "tools/call", "params": {"name": name, "arguments": args}}
        for index, (name, args) in enumerate(tools, start=3)
    )
    return "".join(json.dumps({"jsonrpc": "2.0", **request}) + "\n" for request in requests)


def verify_mcp(stdout: str) -> None:
    responses = [json.loads(line) for line in stdout.splitlines()]
    if [(response.get("jsonrpc"), response.get("id")) for response in responses] != [
        ("2.0", index) for index in range(1, 9)
    ]:
        raise ValueError(f"packaged MCP returned unexpected JSON-RPC responses: {stdout}")
    init, listing, check, docs, patch, preview, add, outside = [response.get("result", {}) for response in responses]
    if init.get("protocolVersion") != "2025-06-18" or init.get("serverInfo", {}).get("name") != "fret":
        raise ValueError(f"packaged MCP failed to initialize: {init}")
    if {tool["name"] for tool in listing.get("tools", [])} != {
        "check", "docs", "patch_sandbox", "preview_check", "add",
        "fret_context_pack", "fret_apply_and_verify", "fret_fixes", "fret_stress",
    }:
        raise ValueError(f"packaged MCP returned the wrong tools: {listing}")

    def content(result: dict) -> dict:
        if result.get("isError") is not False:
            raise ValueError(f"packaged MCP tool failed: {result}")
        return result.get("structuredContent", {})

    if (content(check).get("success") is not True
            or "data-active" not in content(docs).get("text", "")
            or content(patch).get("status") != "sandboxed"
            or content(add).get("entry") != "ui/fret_ui/icons/src/index.fret"):
        raise ValueError("packaged MCP check, docs, patch_sandbox, or add returned unexpected content")
    checked = content(preview)
    if checked.get("phases", {}).get("semantics") != "passed" or not any(
        node.get("name") == "Packaged preview" for node in checked.get("semantics", {}).values()
    ):
        raise ValueError(f"packaged MCP preview did not use the draft: {checked}")
    if outside.get("isError") is not True or "outside workspace" not in outside.get("structuredContent", {}).get("error", ""):
        raise ValueError(f"packaged MCP did not reject an out-of-workspace path: {outside}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive_dir", type=lambda path: Path(path).resolve())
    parser.add_argument("kits_archive_dir", type=lambda path: Path(path).resolve())
    parser.add_argument("--scratch-dir", type=Path, default=Path(tempfile.gettempdir()))
    parser.add_argument("--mode", choices=("all", "builtin-only", "fs-only"), default="all")
    args = parser.parse_args()
    try:
        args.scratch_dir.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="fret-package-smoke-", dir=args.scratch_dir) as sandbox:
            root = Path(sandbox).resolve()
            packages = workspace(root, args.archive_dir, args.kits_archive_dir)
            smoke(root, args.mode, packages)
    except (OSError, ValueError, EOFError, tarfile.TarError, subprocess.CalledProcessError) as error:
        print(f"Packaged Fret smoke failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
