use crate::{Error, RustEdition, default_identifier, type_identifier, unique};
use fret_data::{
    UiBlueprint, blake3_64,
    blueprint::{SectionKind, type_table::NominalTypeKind as Kind},
    runtime::FretBundle,
};
use std::{collections::BTreeMap, fmt::Write};

fn string(data: &mut Vec<u8>, name: &str) {
    data.extend((name.len() as u32).to_le_bytes());
    data.extend(name.as_bytes());
}
// A nominal port need not occur in the extern table. Match the verified hash
// against the compiler's relocated graph, including repeated and recursive nodes.
pub(super) fn hash(source: &UiBlueprint, root: u16) -> Option<u64> {
    let types = &source.host_types()?.nominal;
    let mut data = Vec::new();
    let mut seen = BTreeMap::new();
    let mut work = vec![root];
    while let Some(id) = work.pop() {
        data.push((id >> 15) as u8);
        let id = id & 0x7fff;
        if id < 32 {
            data.extend(id.to_le_bytes());
            continue;
        }
        if let Some(index) = seen.get(&id) {
            data.push(255);
            data.extend(u32::to_le_bytes(*index));
            continue;
        }
        seen.insert(id, seen.len() as u32);
        let ty = types.get(&id)?;
        data.extend([254, ty.kind() as u8]);
        string(&mut data, ty.name());
        data.extend((ty.members().len() as u32).to_le_bytes());
        for (name, child) in ty.members() {
            string(&mut data, name);
            data.push(u8::from(child.is_none()));
        }
        work.extend(
            ty.members()
                .iter()
                .rev()
                .map(|(_, child)| child.unwrap_or(0)),
        );
    }
    Some(blake3_64(&data))
}
pub(super) fn lookup(source: &UiBlueprint, expected: u64) -> Option<u16> {
    if expected == 0 {
        return None;
    }
    source
        .host_types()?
        .nominal
        .keys()
        .flat_map(|&id| [id, id | 0x8000])
        .find(|&id| hash(source, id) == Some(expected))
}

fn layout(source: &UiBlueprint, id: u16) -> Option<(usize, usize, &'static str)> {
    let plain = id & 0x7fff;
    let (size, align, ty) = match plain {
        0 => (1, 1, "u8"),
        1 => (8, 8, "i64"),
        2 => (8, 8, "u64"),
        3..=5 | 7 | 8 => (8, 8, "f64"),
        9 => (16, 4, "[f32; 4]"),
        11..=13 => (16, 8, ""),
        14 | 16..=19 => (16, 1, ""),
        6 | 10 | 15 | 20..=31 => (8, 8, "u64"),
        _ => {
            let node = source.host_types()?.nominal.get(&plain)?;
            if node.kind() == Kind::KeyedTable {
                (8, 8, "u64")
            } else if node.kind() == Kind::List || node.name() == "VirtualAdapter" {
                (16, 8, "")
            } else {
                let mut size = 0usize;
                let mut align = 1;
                for (_, child) in node.members() {
                    let (s, a, _) = layout(source, child.unwrap_or(0))?;
                    align = align.max(a);
                    size = if node.kind() == Kind::Enum {
                        size.max(s)
                    } else {
                        size.next_multiple_of(a) + s
                    };
                }
                if node.kind() == Kind::Enum {
                    align = align.max(2);
                    size += align;
                }
                (size.next_multiple_of(align), align, "")
            }
        }
    };
    Some(if plain == id {
        (size, align, ty)
    } else {
        (size + align, align, "")
    })
}

pub(super) fn materials(
    out: &mut String,
    source: &UiBlueprint,
    bundle: &FretBundle,
    edition: RustEdition,
) -> Result<(), Error> {
    let bus = bundle.host_bus().ok_or(Error::MissingAppBundle)?;
    let mut names = BTreeMap::new();
    for shader in source
        .material_shaders()
        .iter()
        .filter(|s| s.param_schema_hash() != 0)
    {
        let invalid = || Error::InvalidHostMetadata("material layout");
        let desc = (0..bus.header.material_count as usize)
            .filter_map(|i| bus.material(i))
            .find(|d| d.material_name_hash == blake3_64(shader.name().as_bytes()))
            .ok_or_else(invalid)?;
        let bytes = desc.byte_size as usize;
        if bytes > 64
            || !bytes.is_multiple_of(16)
            || desc.param_schema_hash != shader.param_schema_hash()
            || shader.byte_size() != desc.byte_size
        {
            return Err(invalid());
        }
        let name = format!("{}Params", type_identifier(shader.name()));
        unique(&mut names, "material", shader.name(), &name)?;
        let _ = writeln!(
            out,
            "#[allow(dead_code)]\n#[derive(Debug, Clone, Copy)]\n#[repr(C, align(16))]\npub struct {name} {{"
        );
        let mut checks = String::new();
        let mut pack = String::new();
        let mut pos = 0usize;
        let mut fields = BTreeMap::new();
        if let Some(root) = lookup(source, desc.param_schema_hash) {
            let node = &source.host_types().ok_or_else(invalid)?.nominal[&root];
            for (key, ty) in node.members() {
                let (len, align, rust) =
                    layout(source, ty.ok_or_else(invalid)?).ok_or_else(invalid)?;
                let offset = pos.next_multiple_of(align);
                if offset > pos {
                    let _ = writeln!(out, "    pub __pad_{pos}: [u8; {}],", offset - pos);
                }
                let ident = default_identifier(key, edition);
                unique(&mut fields, "material field", key, &ident)?;
                let ty = if rust.is_empty() {
                    format!("[u8; {len}]")
                } else {
                    rust.into()
                };
                let _ = writeln!(out, "    pub {ident}: {ty},");
                let _ = writeln!(
                    checks,
                    "    assert!(::core::mem::offset_of!({name}, {ident}) == {offset});"
                );
                pos = offset + len;
                if rust == "[f32; 4]" {
                    let _ = writeln!(
                        pack,
                        "        for (dst, lane) in bytes[{offset}..{pos}].chunks_exact_mut(4).zip(self.{ident}) {{ dst.copy_from_slice(&lane.to_le_bytes()); }}"
                    );
                } else {
                    let suffix = if rust.is_empty() {
                        ""
                    } else {
                        ".to_le_bytes()"
                    };
                    let _ = writeln!(
                        pack,
                        "        bytes[{offset}..{pos}].copy_from_slice(&self.{ident}{suffix});"
                    );
                }
            }
        } else {
            let _ = writeln!(out, "    pub raw: [u8; {bytes}],");
            pack.push_str("        bytes.copy_from_slice(&self.raw);");
            pos = bytes;
        }
        if pos > bytes {
            return Err(invalid());
        }
        if bytes > pos {
            let _ = writeln!(out, "    pub __pad_{pos}: [u8; {}],", bytes - pos);
        }
        let _ = writeln!(
            out,
            "}}
const _: () = {{
    assert!(::core::mem::size_of::<{name}>() == {bytes});
    assert!(::core::mem::align_of::<{name}>() == 16);
{checks}}};
#[allow(dead_code)]
impl {name} {{
    pub const HOST_SCHEMA_HASH: HostSchemaHash = HOST_SCHEMA_HASH;
    pub const PARAM_SCHEMA_HASH: u64 = {};
    pub fn to_bytes(self) -> [u8; {bytes}] {{
        let mut bytes = [0; {bytes}];
{pack}        bytes
    }}
}}",
            desc.param_schema_hash
        );
    }
    Ok(())
}

pub(super) fn tokens(
    out: &mut String,
    source: &UiBlueprint,
    bundle: &FretBundle,
    edition: RustEdition,
) -> Result<(), Error> {
    let Some(mut bytes) = bundle.schema_metadata() else {
        return Ok(());
    };
    let invalid = || Error::InvalidHostMetadata("tokens");
    let count = bundle
        .section(SectionKind::TypeAndSchemaTable)
        .and_then(|b| b.get(8..12))
        .ok_or_else(invalid)?;
    let schemas = source
        .declarations("tokens")
        .filter_map(|n| n.arg(0)?.as_str())
        .map(|name| (blake3_64(name.as_bytes()), name))
        .collect::<BTreeMap<_, _>>();
    let mut used = BTreeMap::new();
    for _ in 0..u32::from_le_bytes(count.try_into().map_err(|_| invalid())?) {
        let header = {
            let (head, rest) = bytes.split_first_chunk::<32>().ok_or_else(invalid)?;
            bytes = rest;
            head
        };
        let name = u64::from_le_bytes(header[16..24].try_into().map_err(|_| invalid())?);
        let schema = u16::from_le_bytes([header[24], header[25]]);
        let slots = u32::from_le_bytes(header[28..].try_into().map_err(|_| invalid())?);
        for _ in 0..slots {
            let field = {
                let (head, rest) = bytes.split_first_chunk::<16>().ok_or_else(invalid)?;
                bytes = rest;
                head
            };
            if header[26] != 1 {
                continue;
            }
            let Some(name) = schemas.get(&name) else {
                continue;
            };
            let path = bundle
                .string(u32::from_le_bytes(
                    field[..4].try_into().map_err(|_| invalid())?,
                ))
                .ok_or_else(invalid)?;
            let key = format!("{name}{path}");
            let ident = default_identifier(&key, edition).to_ascii_uppercase();
            unique(&mut used, "token", &key, &ident)?;
            let slot = u16::from_le_bytes([field[4], field[5]]);
            let ty = match field[6] {
                0 => "::fret_render::Color",
                1 => "::fret_core::layout::Length",
                2 | 4..=7 => "f64",
                3 => "i64",
                8 => "bool",
                _ => continue,
            };
            let _ = writeln!(
                out,
                "#[allow(dead_code)] pub const {ident}: ::fret_data::TokenHandle<{ty}> = ::fret_data::TokenHandle::new({schema}, {slot}, {key:?});"
            );
        }
    }
    Ok(())
}

#[test]
fn keyed_table_layout_is_a_handle_even_for_struct_values() {
    let source = fret_data::parse_blueprint("@fret(1)\nstruct CommandStrokes { id: RowKey, strokes: List<String> }\nextern readonly sequences: KeyedTable<RowKey, CommandStrokes>?\nexport component Main() { row }").unwrap();
    let (&id, _) = source
        .host_types()
        .unwrap()
        .nominal
        .iter()
        .find(|(_, ty)| ty.kind() == Kind::KeyedTable)
        .unwrap();
    assert_eq!(layout(&source, id), Some((8, 8, "u64")));
}
