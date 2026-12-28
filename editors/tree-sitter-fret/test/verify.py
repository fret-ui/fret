"""Build and exercise the editor grammar in a caller-provided scratch directory."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory, gettempdir


REQUIRED_EXEMPLARS = ("A", "B", "C")


def read_exemplars(spec):
    document = spec.read_text(encoding="utf-8")
    section = re.search(r"^## 6\.[^\n]*\n(.*?)(?=^## |\Z)", document, re.MULTILINE | re.DOTALL)
    if not section:
        raise ValueError("section 6 not found in language specification")
    body = section[1]
    headings = list(re.finditer(r"^### Exemplar ([A-Z]):[^\n]*\n", body, re.MULTILINE))
    by_label = {}
    for idx, match in enumerate(headings):
        label = match.group(1)
        start = match.end()
        end = headings[idx + 1].start() if idx + 1 < len(headings) else len(body)
        blocks = re.findall(r"^```fret[ \t]*\n(.*?)^```[ \t]*$", body[start:end], re.MULTILINE | re.DOTALL)
        if blocks:
            by_label.setdefault(label, []).extend(blocks)
    missing = [label for label in REQUIRED_EXEMPLARS if not by_label.get(label)]
    if missing:
        raise ValueError(f"missing Fret exemplar code blocks in section 6 for: {', '.join(missing)}")
    ordered = []
    for label in REQUIRED_EXEMPLARS:
        ordered.extend(by_label[label])
    for label, blocks in by_label.items():
        if label not in REQUIRED_EXEMPLARS:
            ordered.extend(blocks)
    return ordered


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scratch", type=Path, default=Path(gettempdir()))
    parser.add_argument("--tree-sitter", default="tree-sitter")
    parser.add_argument(
        "--exemplars-only", action="store_true",
        help="parse the language specification exemplars without registries or examples",
    )
    args = parser.parse_args()
    executable = shutil.which(args.tree_sitter)
    if executable is None:
        parser.error("install the Tree-sitter CLI or pass --tree-sitter")
    executable = Path(executable).resolve()
    args.scratch.mkdir(parents=True, exist_ok=True)

    source = Path(__file__).resolve().parents[1]
    editors = source.parent
    repo = editors.parent
    try:
        exemplars = read_exemplars(repo / "docs" / "fret-language-spec.md")
    except ValueError as err:
        parser.error(str(err))
    if not args.exemplars_only:
        examples = sorted((repo / "examples").rglob("*.fret"))
        registries = sorted((repo / "registries").rglob("*.fret"))
        if not examples or not registries:
            parser.error("run this check from the Fret source checkout")

    zed = editors / "zed" / "languages" / "fret"
    for name in ("highlights", "indents", "brackets", "outline"):
        query = f"{name}.scm"
        if (source / "queries" / query).read_bytes() != (zed / query).read_bytes():
            parser.error(f"Zed {query} differs from the grammar query")

    with TemporaryDirectory(prefix="fret-grammar-", dir=args.scratch.resolve()) as temporary:
        work = Path(temporary)
        grammar = work / source.name
        (grammar / "src").mkdir(parents=True)
        for name in ("grammar.js", "tree-sitter.json", "src/scanner.c"):
            shutil.copyfile(source / name, grammar / name)
        for directory in ("queries", "test/corpus"):
            shutil.copytree(source / directory, grammar / directory)

        config = work / "config.json"
        config.write_text(json.dumps({"parser-directories": [str(work)]}), encoding="utf-8")
        exemplar_paths = []
        for index, exemplar in enumerate(exemplars, start=1):
            path = work / f"exemplar-{index}.fret"
            path.write_text(exemplar, encoding="utf-8")
            exemplar_paths.append(path)
        env = dict(
            os.environ,
            TREE_SITTER_LIBDIR=str(work / "lib"),
            XDG_CACHE_HOME=str(work / "cache"),
            TMPDIR=str(work),
            TEMP=str(work),
            TMP=str(work),
        )

        def run(*arguments, stdout=None):
            subprocess.run([executable, *arguments], cwd=grammar, env=env, check=True, stdout=stdout)

        run("generate")
        for name in ("parser.c", "node-types.json", "tree_sitter/parser.h", "tree_sitter/array.h", "tree_sitter/alloc.h"):
            if (grammar / "src" / name).read_bytes() != (source / "src" / name).read_bytes():
                parser.error(f"stale generated src/{name}, regenerate with tree-sitter-cli@0.26.3")
        run("test", "--show-fields", "--config-path", config)
        run("parse", "--quiet", "--config-path", config, *exemplar_paths)
        for query in sorted((grammar / "queries").glob("*.scm")):
            run("query", "--quiet", "--config-path", config, query, *exemplar_paths, stdout=subprocess.DEVNULL)
        run("highlight", "--config-path", config, *exemplar_paths, stdout=subprocess.DEVNULL)
        print(f"Parsed {len(exemplars)} language specification exemplars and verified query parity.", flush=True)

        if not args.exemplars_only:
            paths = work / "paths.txt"
            paths.write_text("\n".join(map(str, registries + examples)) + "\n", encoding="utf-8")
            run("parse", "--quiet", "--stat", "--paths", paths, "--config-path", config)
            print(f"Parsed {len(registries)} registry and {len(examples)} example files without syntax errors.")


if __name__ == "__main__":
    main()
