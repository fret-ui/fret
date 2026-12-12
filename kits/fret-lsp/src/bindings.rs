use std::{
    collections::BTreeSet,
    env,
    path::{Path, PathBuf},
};

use fret_data::asset::AssetUri;
use fret_syntax::ast::{Action, AstNode, Extern};
use fret_tooling::{
    ByteSpan, Position, Source,
    project::{cargo_manifest_has_workspace, manifest_package_name},
    semantic::{DocumentIndex, Symbol, SymbolKind},
};
use serde_json::Value;

use crate::{
    files::{
        canonical_path, is_rust_source, is_source, project_manifest, raw_file_path, read_text,
    },
    syntax::bytes,
};

#[derive(Debug)]
pub(crate) struct Binding {
    fret_uri: String,
    fret_offset: usize,
    symbol: String,
    kind: String,
    rust_path: PathBuf,
    pub(crate) rust_line: usize,
}

pub(crate) struct BindingIndex {
    base: PathBuf,
    entries: Vec<Binding>,
}

pub(crate) fn read_indexes<'a>(
    file: &'a Path,
    root: &'a Path,
    boundary: &'a Path,
) -> impl Iterator<Item = BindingIndex> + 'a {
    read_indexes_with_target(
        file,
        root,
        boundary,
        env::var_os("CARGO_TARGET_DIR").map(PathBuf::from),
        env::current_dir().ok(),
    )
}

fn read_indexes_with_target<'a>(
    file: &'a Path,
    root: &'a Path,
    boundary: &'a Path,
    target: Option<PathBuf>,
    invocation: Option<PathBuf>,
) -> impl Iterator<Item = BindingIndex> + 'a {
    let cargo_roots: Vec<_> = file
        .ancestors()
        .skip(1)
        .filter(|path| path.join("Cargo.toml").is_file())
        .collect();
    let target_base = cargo_roots
        .iter()
        .copied()
        .find(|base| {
            read_text(base, &base.join("Cargo.toml"))
                .is_some_and(|text| cargo_manifest_has_workspace(&text))
        })
        .or_else(|| cargo_roots.first().copied())
        .unwrap_or(boundary);
    let mut candidates = Vec::new();
    if let Some(target) = target.filter(|path| !path.as_os_str().is_empty()) {
        if target.is_absolute() {
            candidates.push((target_base, target));
        } else {
            for cwd in invocation
                .as_deref()
                .into_iter()
                .chain(cargo_roots.iter().copied())
                .chain([root])
            {
                candidates.push((target_base, cwd.join(&target)));
            }
        }
    }
    candidates.extend(
        cargo_roots
            .into_iter()
            .chain([root])
            .map(|base| (base, base.join("target"))),
    );
    let mut visited = BTreeSet::new();
    candidates.into_iter().filter_map(move |(base, target)| {
        let target = dunce::canonicalize(target).ok()?;
        if !visited.insert(target.clone()) {
            return None;
        }
        let entries = parse_index(&read_text(&target, &target.join(".fret-index.json"))?);
        (!entries.is_empty()).then(|| BindingIndex {
            base: base.to_owned(),
            entries,
        })
    })
}

impl BindingIndex {
    /// `None` means this index did not match. Conflicting anchors stop the lookup.
    pub(crate) fn locate<T: PartialEq>(
        &self,
        matched: impl FnMut(&Binding) -> Option<T>,
    ) -> Option<Result<T, ()>> {
        let mut locations = self.entries.iter().filter_map(matched);
        let first = locations.next()?;
        Some(
            locations
                .all(|location| location == first)
                .then_some(first)
                .ok_or(()),
        )
    }

    pub(crate) fn paths(&self, binding: &Binding, boundary: &Path) -> Option<(PathBuf, PathBuf)> {
        let rust = canonical_path(&self.base.join(&binding.rust_path))?;
        if !rust.starts_with(boundary) || !is_rust_source(&rust) {
            return None;
        }
        let fret = binding.fret_path(&self.base, &rust, boundary)?;
        Some((fret, rust))
    }
}

fn fret_file(path: &Path, boundary: &Path) -> Option<PathBuf> {
    let path = canonical_path(path)?;
    (path.starts_with(boundary) && path.is_file() && is_source(&path)).then_some(path)
}

fn cargo_package_root<'a>(path: &'a Path, boundary: &Path) -> Option<&'a Path> {
    path.ancestors()
        .skip(1)
        .take_while(|path| path.starts_with(boundary))
        .find(|path| {
            read_text(path, &path.join("Cargo.toml"))
                .and_then(|text| manifest_package_name(&text))
                .is_some()
        })
}

fn fret_package(path: &Path, boundary: &Path) -> Option<(PathBuf, String)> {
    let manifest = project_manifest(path.parent()?, Some(boundary)).ok()??;
    let root = manifest.parent()?;
    let name = manifest_package_name(&read_text(root, &manifest)?)?;
    Some((root.to_owned(), name))
}

fn binding_package_root(path: &Path, boundary: &Path) -> Option<PathBuf> {
    fret_package(path, boundary)
        .map(|(root, _)| root)
        .into_iter()
        .chain(cargo_package_root(path, boundary).map(Path::to_owned))
        .max_by_key(|root| root.components().count())
}

fn parse_index(text: &str) -> Vec<Binding> {
    let Ok(index) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    if index["version"].as_u64() != Some(1) {
        return Vec::new();
    }
    let Some(entries) = index["entries"].as_array() else {
        return Vec::new();
    };
    entries.iter().filter_map(Binding::from_json).collect()
}

impl Binding {
    fn from_json(entry: &Value) -> Option<Self> {
        let string = |field: &str| {
            let value = entry.get(field)?.as_str()?;
            (!value.is_empty()).then(|| value.to_owned())
        };
        let integer = |field: &str| usize::try_from(entry.get(field)?.as_u64()?).ok();
        Some(Self {
            fret_uri: string("fret_uri")?,
            fret_offset: integer("fret_offset")?,
            symbol: string("symbol")?,
            kind: string("kind")?,
            rust_path: PathBuf::from(string("rust_path")?),
            // The index uses byte offsets in Fret and one-based line numbers in Rust.
            rust_line: integer("rust_line")?.checked_sub(1)?,
        })
    }

    fn fret_path(&self, base: &Path, rust: &Path, boundary: &Path) -> Option<PathBuf> {
        if self.fret_uri.starts_with("file:") {
            return fret_file(&raw_file_path(&self.fret_uri.parse().ok()?)?, boundary);
        }
        let path = Path::new(&self.fret_uri);
        if path.is_absolute() {
            return fret_file(path, boundary);
        }
        let uri = AssetUri::new(self.fret_uri.strip_prefix("./").unwrap_or(&self.fret_uri)).ok()?;
        if uri.scheme().is_some() {
            return None;
        }
        if let Some(package) = uri.package_id() {
            let (root, name) = fret_package(rust, boundary)?;
            return (name == package).then(|| fret_file(&root.join(uri.rel_path()), boundary))?;
        }
        // Asset URIs written by bindgen can omit the leading `./` for package-relative paths.
        let workspace = (!self.fret_uri.starts_with("./"))
            .then(|| fret_file(&base.join(uri.as_str()), boundary))
            .flatten();
        let Some(root) = binding_package_root(rust, boundary) else {
            return workspace;
        };
        let package = fret_file(&root.join(uri.rel_path()), boundary);
        match (workspace, package) {
            (Some(workspace), Some(package)) if workspace != package => {
                let owns =
                    |file: &Path| binding_package_root(file, boundary).as_ref() == Some(&root);
                match (owns(&workspace), owns(&package)) {
                    (true, false) => Some(workspace),
                    (false, true) => Some(package),
                    _ => None,
                }
            }
            (workspace, package) => workspace.or(package),
        }
    }

    pub(crate) fn fret_symbol<'a>(&self, index: &'a DocumentIndex) -> Option<&'a Symbol> {
        if index.parse().revision() != Some("1")
            || !index.source().is_char_boundary(self.fret_offset)
        {
            return None;
        }
        let mut symbols = index.symbols().iter().filter(|symbol| {
            let name = symbol.span.bytes;
            (self.fret_offset == symbol.declaration.bytes.start
                || (name.start..name.end).contains(&self.fret_offset))
                && self.kind_matches(symbol.kind)
        });
        let symbol = symbols.next()?;
        symbols.next().is_none().then_some(symbol)
    }

    fn kind_matches(&self, kind: SymbolKind) -> bool {
        match self.kind.as_str() {
            "extern" => kind == SymbolKind::Extern,
            "path" => matches!(
                kind,
                SymbolKind::Extern | SymbolKind::State | SymbolKind::Computed | SymbolKind::Token
            ),
            "local" => matches!(kind, SymbolKind::State | SymbolKind::Computed),
            "state" => kind == SymbolKind::State,
            "computed" => kind == SymbolKind::Computed,
            "type" => matches!(
                kind,
                SymbolKind::Record | SymbolKind::Enum | SymbolKind::TypeAlias
            ),
            "struct" | "record" => kind == SymbolKind::Record,
            "enum" => kind == SymbolKind::Enum,
            "enum_case" => kind == SymbolKind::EnumCase,
            "type_alias" => kind == SymbolKind::TypeAlias,
            "constant" | "const" => kind == SymbolKind::Constant,
            "function" | "fn" => kind == SymbolKind::Function,
            "action" => kind == SymbolKind::Action,
            "component" | "template" => kind == SymbolKind::Template,
            "context" => kind == SymbolKind::Context,
            "theme" => kind == SymbolKind::Theme,
            "keyframes" => kind == SymbolKind::Keyframes,
            "slot" => kind == SymbolKind::Slot,
            "token" => kind == SymbolKind::Token,
            _ => false,
        }
    }

    pub(crate) fn rust_span(
        &self,
        index: &DocumentIndex,
        symbol: &Symbol,
        rust: &Source,
    ) -> Option<ByteSpan> {
        let start = rust.byte_offset(Position {
            line: self.rust_line,
            character: 0,
        })?;
        let line = rust.text()[start..].split(['\r', '\n']).next()?;
        let (name, column) = rust_declaration(line)?;
        let wire_name = wire_name(index, symbol);
        let indexed_name = self.symbol.rsplit("::").next()?;
        // Bindgen derives identifiers from authored names, or from the wire path for externs.
        // An overridden path constant still carries the source wire name in its initializer.
        let wire_value = wire_name.as_ref().and_then(|_| constant_value(line));
        let same_wire_value = wire_value.is_some() && wire_value == wire_name;
        let derived_name = same_binding_name(name, &symbol.name)
            || wire_name
                .as_deref()
                .is_some_and(|wire| same_binding_name(name, wire));
        let fret_matches = indexed_name == symbol.name
            || wire_name.as_deref() == Some(self.symbol.as_str())
            || indexed_name == name && (derived_name || same_wire_value);
        let rust_matches = wire_value
            .as_ref()
            .map_or(derived_name, |_| same_wire_value);
        (fret_matches && rust_matches).then_some(ByteSpan {
            start: start + column,
            end: start + column + name.len(),
        })
    }
}

fn wire_name(index: &DocumentIndex, symbol: &Symbol) -> Option<String> {
    if !matches!(symbol.kind, SymbolKind::Extern | SymbolKind::Action) {
        return None;
    }
    let declaration = index
        .parse()
        .root()
        .children()
        .find(|node| bytes(node.range()) == symbol.declaration.bytes)?;
    let host_name = match symbol.kind {
        SymbolKind::Extern => Extern::cast(declaration)?.host_name(),
        SymbolKind::Action => Action::cast(declaration)?.host_name(),
        _ => return None,
    };
    host_name.map_or_else(
        || Some(symbol.name.clone()),
        |token| fret_syntax::decode_string_literal(token.text()),
    )
}

fn same_binding_name(left: &str, right: &str) -> bool {
    fn spelling(name: &str) -> impl Iterator<Item = u8> + '_ {
        name.bytes()
            .filter(u8::is_ascii_alphanumeric)
            .map(|byte| byte.to_ascii_lowercase())
    }
    spelling(left).eq(spelling(right))
}

fn constant_value(line: &str) -> Option<String> {
    serde_json::from_str(line.split_once('=')?.1.trim().strip_suffix(';')?.trim()).ok()
}

fn rust_declaration(line: &str) -> Option<(&str, usize)> {
    let head = line.trim_start();
    let (word, rest) = identifier(head)?;
    let (head, public) = if word == "pub" {
        let rest = rest.trim_start();
        let rest = if rest.starts_with('(') {
            rest.split_once(')')?.1.trim_start()
        } else {
            rest
        };
        (rest, true)
    } else {
        (head, false)
    };
    let (name, rest) = identifier(head)?;
    if matches!(
        name,
        "const" | "fn" | "struct" | "enum" | "type" | "static" | "mod"
    ) {
        let declaration = rest.trim_start();
        let (name, _) = identifier(declaration)?;
        return Some((name, line.len() - declaration.len()));
    }
    let rest = rest.trim_start();
    (rest.starts_with([',', '(', '{']) || public && rest.starts_with(':'))
        .then_some((name, line.len() - head.len()))
}

fn identifier(text: &str) -> Option<(&str, &str)> {
    if !text
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
    {
        return None;
    }
    let end = text
        .find(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .unwrap_or(text.len());
    Some(text.split_at(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_one_anchors_validate_both_source_spans() {
        let fret = include_str!("../tests/fixtures/bindings/hud.fret").replace("\r\n", "\n");
        let rust = include_str!("../tests/fixtures/bindings/hud.rs").replace("\r\n", "\n");
        let entries = parse_index(include_str!("../tests/fixtures/bindings/index.json"));
        let index = DocumentIndex::new("hud.fret", &fret);
        let source = Source::new("hud.rs", &rust);
        assert_eq!(entries.len(), 3);
        for (entry, (fret_name, rust_name)) in
            entries
                .iter()
                .zip([("hp", "PLAYER_HP"), ("cast", "Cast"), ("Hud", "HUD")])
        {
            let symbol = entry.fret_symbol(&index).unwrap();
            let fret_span = symbol.span.bytes;
            let rust_span = entry.rust_span(&index, symbol, &source).unwrap();
            assert_eq!(&fret[fret_span.start..fret_span.end], fret_name);
            assert_eq!(&rust[rust_span.start..rust_span.end], rust_name);
        }
        let symbol = entries[1].fret_symbol(&index).unwrap();
        let stale = Source::new("hud.rs", format!("\n{rust}"));
        assert!(entries[1].rust_span(&index, symbol, &stale).is_none());

        let renamed = fret.replace("extern hp:", "extern mp:");
        let index = DocumentIndex::new("hud.fret", &renamed);
        let symbol = entries[0].fret_symbol(&index).unwrap();
        assert!(entries[0].rust_span(&index, symbol, &source).is_none());
    }

    #[test]
    fn invalid_index_versions_and_records_are_ignored() {
        assert!(parse_index("{").is_empty());
        assert!(parse_index(r#"{"version":2,"entries":[]}"#).is_empty());
        let mut index: Value =
            serde_json::from_str(include_str!("../tests/fixtures/bindings/index.json")).unwrap();
        index["entries"][0]["rust_line"] = Value::from(0);
        assert_eq!(parse_index(&index.to_string()).len(), 2);
        index["entries"][1]["fret_offset"] = Value::from(-1);
        index["entries"][2]["fret_offset"] = Value::from(-1);
        assert!(parse_index(&index.to_string()).is_empty());
    }

    #[test]
    fn index_prefers_explicit_target_then_ancestor_cargo_target() {
        use std::fs;

        let directory = tempfile::tempdir().unwrap();
        let cargo = dunce::canonicalize(directory.path()).unwrap();
        let root = cargo.join("packages/app/ui");
        let file = root.join("hud.fret");
        let explicit = cargo.join("build");
        fs::create_dir_all(root.join("target")).unwrap();
        fs::create_dir_all(cargo.join("target")).unwrap();
        fs::create_dir(&explicit).unwrap();
        fs::write(cargo.join("Cargo.toml"), "[workspace]\n").unwrap();
        let fixture = include_str!("../tests/fixtures/bindings/index.json");
        fs::write(
            root.join("target/.fret-index.json"),
            fixture.replace("hud.rs", "fallback.rs"),
        )
        .unwrap();
        fs::write(
            cargo.join("target/.fret-index.json"),
            fixture.replace("hud.rs", "workspace.rs"),
        )
        .unwrap();
        fs::write(
            explicit.join(".fret-index.json"),
            fixture.replace("hud.rs", "custom.rs"),
        )
        .unwrap();
        assert_eq!(
            read_indexes_with_target(&file, &root, &cargo, Some(explicit), None)
                .next()
                .unwrap()
                .entries[0]
                .rust_path,
            Path::new("custom.rs")
        );
        assert_eq!(
            read_indexes_with_target(&file, &root, &cargo, None, None)
                .next()
                .unwrap()
                .entries[0]
                .rust_path,
            Path::new("workspace.rs")
        );
        fs::remove_file(cargo.join("target/.fret-index.json")).unwrap();
        assert_eq!(
            read_indexes_with_target(&file, &root, &cargo, None, None)
                .next()
                .unwrap()
                .entries[0]
                .rust_path,
            Path::new("fallback.rs")
        );
    }

    #[test]
    fn relative_target_lookup_uses_the_invocation_and_ancestor_cargo_roots() {
        use std::fs;

        let directory = tempfile::tempdir().unwrap();
        let workspace = dunce::canonicalize(directory.path()).unwrap();
        let member = workspace.join("apps/hud");
        let authored = member.join("ui/hud.fret");
        let generated = member.join("src/hud.rs");
        fs::create_dir_all(authored.parent().unwrap()).unwrap();
        fs::create_dir_all(generated.parent().unwrap()).unwrap();
        fs::write(
            workspace.join("Cargo.toml"),
            "[workspace]\nmembers = ['apps/hud']\n",
        )
        .unwrap();
        fs::write(member.join("Cargo.toml"), "[package]\nname = 'hud'\n").unwrap();
        fs::write(
            &authored,
            include_str!("../tests/fixtures/bindings/hud.fret"),
        )
        .unwrap();
        fs::write(
            &generated,
            include_str!("../tests/fixtures/bindings/hud.rs"),
        )
        .unwrap();
        let index = include_str!("../tests/fixtures/bindings/index.json")
            .replace("hud.fret", "apps/hud/ui/hud.fret")
            .replace("hud.rs", "apps/hud/src/hud.rs");
        for (cwd, invocation) in [
            (&workspace, None),
            (&member.join("ui"), Some(member.join("ui"))),
        ] {
            let target = cwd.join("build");
            fs::create_dir(&target).unwrap();
            fs::write(target.join(".fret-index.json"), &index).unwrap();
            let found = read_indexes_with_target(
                &authored,
                &member,
                &workspace,
                Some("build".into()),
                invocation,
            )
            .next()
            .unwrap();
            assert_eq!(found.base, workspace);
            assert_eq!(
                found.paths(&found.entries[0], &workspace),
                Some((authored.clone(), generated.clone()))
            );
            fs::remove_file(target.join(".fret-index.json")).unwrap();
        }
    }

    #[test]
    fn standalone_package_uses_its_cargo_root_for_explicit_targets() {
        use std::fs;

        let directory = tempfile::tempdir().unwrap();
        let monorepo = dunce::canonicalize(directory.path()).unwrap();
        let package = monorepo.join("apps/hud");
        let target = monorepo.join("build");
        let authored = package.join("src/hud.fret");
        let generated = package.join("src/hud.rs");
        fs::create_dir_all(authored.parent().unwrap()).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(package.join("Cargo.toml"), "[package]\nname = 'hud'\n").unwrap();
        fs::write(
            &authored,
            include_str!("../tests/fixtures/bindings/hud.fret"),
        )
        .unwrap();
        fs::write(
            &generated,
            include_str!("../tests/fixtures/bindings/hud.rs"),
        )
        .unwrap();
        let index = include_str!("../tests/fixtures/bindings/index.json")
            .replace("hud.fret", "src/hud.fret")
            .replace("hud.rs", "src/hud.rs");
        fs::write(target.join(".fret-index.json"), index).unwrap();

        for explicit in [target, PathBuf::from("build")] {
            let found = read_indexes_with_target(
                &authored,
                &monorepo,
                &monorepo,
                Some(explicit),
                Some(monorepo.clone()),
            )
            .next()
            .unwrap();
            assert_eq!(found.base, package);
            assert_eq!(
                found.paths(&found.entries[0], &monorepo),
                Some((authored.clone(), generated.clone()))
            );
        }
    }
}
