use std::{fmt::Write, io, path::Path};

use fret_data::{BlueprintNode, SourceSpan, UiBlueprint, asset::AssetUri};

use crate::{Generated, write_output};

/// Connects an authored declaration name to a definition in generated Rust.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SymbolAnchor {
    /// Canonical asset URI, or `None` for an inline document.
    pub fret_uri: Option<AssetUri>,
    /// Zero-based UTF-8 byte offset of the declaration name in its original source.
    pub fret_offset: usize,
    /// The authored Fret identifier at `fret_offset`.
    pub fret_name: String,
    /// The host key for an extern or action.
    pub host_name: Option<String>,
    /// The emitted Rust identifier, including any alias or naming override.
    pub symbol: String,
    /// Declaration kind recorded in the index (`extern`, `action` or `component`).
    pub kind: &'static str,
    /// One-based line number in [`Generated::code`].
    pub rust_line: usize,
}

/// Writes a complete version 1 `.fret-index.json` snapshot into `target_dir`.
///
/// Each input contains a generated module, its workspace-relative or absolute Rust
/// file path, and an optional asset URI for an anonymously parsed document. Loaded
/// documents use their canonical asset URIs. Anonymous declarations without an asset
/// URI are omitted. Identical bytes preserve the index's modification time.
pub fn write_symbol_index<'a>(
    target_dir: impl AsRef<Path>,
    outputs: impl IntoIterator<Item = (&'a Generated, &'a Path, Option<&'a AssetUri>)>,
) -> io::Result<bool> {
    let mut entries = Vec::new();
    for (generated, rust_path, inline_fret_uri) in outputs {
        let rust_path = rust_path
            .to_str()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a nonempty UTF-8 Rust path",
                )
            })?;
        entries.extend(generated.manifest.symbols.iter().filter_map(|anchor| {
            let uri = anchor.fret_uri.as_ref().or(inline_fret_uri)?;
            Some((
                uri.as_str(),
                anchor.fret_offset,
                &anchor.fret_name,
                anchor.host_name.as_deref(),
                &anchor.symbol,
                anchor.kind,
                rust_path,
                anchor.rust_line,
            ))
        }));
    }
    entries.sort_unstable();
    entries.dedup();
    let mut json = String::from(r#"{"version":1,"entries":["#);
    for (index, (uri, fret_offset, fret_name, host_name, symbol, kind, rust_path, rust_line)) in
        entries.into_iter().enumerate()
    {
        if index != 0 {
            json.push(',');
        }
        json.push_str("{\"fret_uri\":");
        json_string(&mut json, uri);
        let _ = write!(json, ",\"fret_offset\":{fret_offset},\"fret_name\":");
        json_string(&mut json, fret_name);
        if let Some(host_name) = host_name {
            json.push_str(",\"host_name\":");
            json_string(&mut json, host_name);
        }
        json.push_str(",\"symbol\":");
        json_string(&mut json, symbol);
        json.push_str(",\"kind\":");
        json_string(&mut json, kind);
        json.push_str(",\"rust_path\":");
        json_string(&mut json, rust_path);
        let _ = write!(json, ",\"rust_line\":{rust_line}}}");
    }
    json.push_str("]}\n");
    write_output(
        &target_dir.as_ref().join(".fret-index.json"),
        json.as_bytes(),
    )
}

fn json_string(out: &mut String, value: &str) {
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\0'..='\u{1f}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(character));
            }
            _ => out.push(character),
        }
    }
    out.push('"');
}

#[derive(Clone)]
pub(super) struct Origin {
    span: SourceSpan,
    kind: &'static str,
    host_name: Option<String>,
}

impl Origin {
    pub fn new(node: &BlueprintNode) -> Option<Self> {
        let kind = match node.tag.as_str() {
            "extern" => "extern",
            "action" => "action",
            "component" => "component",
            _ => return None,
        };
        let name = node.arg(0)?;
        let host_name = match kind {
            "extern" | "action" => Some(name.as_str()?.to_owned()),
            _ => None,
        };
        Some(Self {
            span: name.span,
            kind,
            host_name,
        })
    }

    pub fn resolve(
        self,
        blueprint: &UiBlueprint,
        symbol: String,
        rust_line: usize,
    ) -> Option<SymbolAnchor> {
        let snapshot = blueprint.source_snapshot(self.span.file_id)?;
        let end = self.span.start.checked_add(self.span.len)?;
        let name = snapshot.bytes().get(self.span.start..end)?;
        Some(SymbolAnchor {
            fret_uri: snapshot.uri().cloned(),
            fret_offset: self.span.start,
            fret_name: std::str::from_utf8(name).ok()?.to_owned(),
            host_name: self.host_name,
            symbol,
            kind: self.kind,
            rust_line,
        })
    }
}

pub(super) type Offsets = Vec<(usize, Origin, String)>;

pub(super) fn record(out: &str, offsets: &mut Offsets, origins: &[Origin], symbol: &str) {
    offsets.extend(
        origins
            .iter()
            .cloned()
            .map(|origin| (out.len(), origin, symbol.to_owned())),
    );
}
