use super::*;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor},
};
use std::fmt;
// Flat preorder records decouple JSON recursion from document depth and keep
// allocator state, ropes and persistent storage out of the wire contract.
#[derive(Serialize)]
struct Envelope {
    version: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    edges: Option<SliceEdges>,
    slice: Slice,
}
#[derive(Serialize)]
enum Slice {
    Inline(Content),
    Blocks(Vec<Record>),
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    kind: BlockKind,
    attrs: std::collections::BTreeMap<String, String>,
    content: Content,
    children: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    text: String,
    objects: Vec<(usize, InlineObject)>,
    marks: Vec<MarkSpan>,
}
// Carry the caller's per-decode limit down to the record sequence. Serde
// invokes the element seed only if another element is actually present.
struct EnvelopeReader(usize);
struct SliceReader(usize);
struct Records(usize);
struct RejectRecord;
impl<'de> DeserializeSeed<'de> for RejectRecord {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, _: D) -> std::result::Result<(), D::Error> {
        Err(D::Error::custom("block limit exceeded"))
    }
}
impl<'de> DeserializeSeed<'de> for Records {
    type Value = Vec<Record>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_seq(self)
    }
}
impl<'de> Visitor<'de> for Records {
    type Value = Vec<Record>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a bounded block sequence")
    }
    fn visit_seq<A: SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut records = Vec::new();
        while records.len() < self.0 {
            let Some(record) = seq.next_element()? else {
                return Ok(records);
            };
            records.push(record);
        }
        seq.next_element_seed(RejectRecord)?;
        Ok(records)
    }
}
impl<'de> DeserializeSeed<'de> for SliceReader {
    type Value = Slice;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Slice, D::Error> {
        d.deserialize_map(self)
    }
}
impl<'de> Visitor<'de> for SliceReader {
    type Value = Slice;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("one clipboard slice")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Slice, A::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier)]
        enum Kind {
            Inline,
            Blocks,
        }
        match map.next_key()? {
            Some(Kind::Inline) => map.next_value().map(Slice::Inline),
            Some(Kind::Blocks) => map.next_value_seed(Records(self.0)).map(Slice::Blocks),
            None => Err(A::Error::custom("missing slice kind")),
        }
    }
}
impl<'de> Visitor<'de> for EnvelopeReader {
    type Value = (Slice, Option<SliceEdges>);
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a versioned clipboard envelope")
    }
    fn visit_map<A: MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "lowercase")]
        enum Field {
            Version,
            Edges,
            Slice,
        }
        let mut version = None;
        let mut edges = None;
        let mut slice = None;
        while let Some(key) = map.next_key()? {
            match key {
                Field::Version if version.is_some() => {
                    return Err(A::Error::duplicate_field("version"));
                }
                Field::Version => version = Some(map.next_value::<u16>()?),
                Field::Edges if edges.is_some() => return Err(A::Error::duplicate_field("edges")),
                Field::Edges => edges = Some(map.next_value()?),
                Field::Slice if slice.is_some() => return Err(A::Error::duplicate_field("slice")),
                Field::Slice => slice = Some(map.next_value_seed(SliceReader(self.0))?),
            }
        }
        if !matches!((version, edges), (Some(1), None) | (Some(2), Some(_))) {
            return Err(A::Error::custom("unsupported clipboard version"));
        }
        Ok((
            slice.ok_or_else(|| A::Error::missing_field("slice"))?,
            edges,
        ))
    }
}
fn read_slice(bytes: &[u8], max_blocks: usize) -> serde_json::Result<(Slice, Option<SliceEdges>)> {
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let slice = decoder.deserialize_map(EnvelopeReader(max_blocks))?;
    decoder.end()?;
    Ok(slice)
}
impl Content {
    fn encode(i: &InlineContent) -> Self {
        Self {
            text: i.text(),
            objects: i.objects().entries(),
            marks: i.marks().spans().to_vec(),
        }
    }
    fn decode(self) -> Result<InlineContent> {
        InlineContent::from_parts(&self.text, self.objects, self.marks)
    }
}
fn read_block(records: &mut std::vec::IntoIter<Record>, depth: u16, max: u16) -> Result<Block> {
    if depth > max.min(64) {
        return Err(DocError::Depth);
    }
    let r = records.next().ok_or(DocError::Clipboard)?;
    if r.children > records.len() {
        return Err(DocError::Clipboard);
    }
    let mut children = vec![];
    for _ in 0..r.children {
        children.push(read_block(records, depth + 1, max)?)
    }
    Ok(Block {
        kind: r.kind,
        attrs: r.attrs.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        content: r.content.decode()?,
        children,
    })
}
impl DocSlice {
    /// Encode a deterministic versioned envelope.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let slice = match self {
            Self::Inline(c) => Slice::Inline(Content::encode(c)),
            Self::Blocks(blocks) | Self::Fragment(blocks, _) => {
                for b in blocks {
                    if !b.kind.flow() {
                        return Err(Schema);
                    }
                    b.validate(1, 64)?;
                }
                let mut work: Vec<_> = blocks.iter().rev().collect();
                let mut records = vec![];
                while let Some(b) = work.pop() {
                    records.push(Record {
                        kind: b.kind.clone(),
                        attrs: b
                            .attrs
                            .iter()
                            .map(|(k, v)| (k.to_string(), v.clone()))
                            .collect(),
                        content: Content::encode(&b.content),
                        children: b.children.len(),
                    });
                    work.extend(b.children.iter().rev())
                }
                Slice::Blocks(records)
            }
        };
        let edges = match self {
            Self::Fragment(blocks, e) => {
                e.validate(blocks)?;
                Some(*e)
            }
            _ => None,
        };
        serde_json::to_vec(&Envelope {
            version: if edges.is_some() { 2 } else { 1 },
            edges,
            slice,
        })
        .map_err(|_| DocError::Clipboard)
    }
    /// Decode a bounded envelope, checking version, grid shape and inline invariants.
    pub fn decode(bytes: &[u8], limits: DecodeLimits) -> Result<Self> {
        if bytes.len() > limits.max_bytes {
            return Err(DocError::Clipboard);
        }
        let (slice, edges) =
            read_slice(bytes, limits.max_blocks).map_err(|_| DocError::Clipboard)?;
        match slice {
            Slice::Inline(_) if edges.is_some() => Err(DocError::Clipboard),
            Slice::Inline(c) => Ok(Self::Inline(Arc::new(c.decode()?))),
            Slice::Blocks(records) => {
                let mut records = records.into_iter();
                let mut blocks = vec![];
                while records.len() > 0 {
                    let b = read_block(&mut records, 1, limits.max_depth)?;
                    if !b.kind.flow() {
                        return Err(Schema);
                    }
                    b.validate(1, limits.max_depth)?;
                    blocks.push(b)
                }
                Ok(match edges {
                    Some(e) => {
                        e.validate(&blocks)?;
                        Self::Fragment(blocks, e)
                    }
                    None => Self::Blocks(blocks),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn record_limit_precedes_parsing_the_next_payload() {
        let encoded = DocSlice::Blocks(vec![Block::default()]).encode().unwrap();
        assert!(read_slice(&encoded, 1).is_ok());
        let mut truncated = encoded.strip_suffix(b"]}}").unwrap().to_vec();
        truncated.extend_from_slice(br#",{"kind": "#);
        let error = read_slice(&truncated, 1).err().unwrap();
        assert!(error.to_string().contains("block limit exceeded"));
        assert!(read_slice(&truncated, 2).err().unwrap().is_eof());
        assert!(read_slice(&encoded, 0).is_err());
    }
}
