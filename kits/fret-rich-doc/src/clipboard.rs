use super::*;
use serde::ser::{SerializeSeq, Serializer};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor},
};
use std::{fmt, io};
// Flat preorder records decouple JSON recursion from document depth and keep
// allocator state, ropes and persistent storage out of the wire contract.
#[derive(Serialize)]
struct Envelope<'a> {
    version: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    edges: Option<SliceEdges>,
    slice: WireSlice<'a>,
}
#[derive(Serialize)]
enum WireSlice<'a> {
    Inline(WireContent<'a>),
    Blocks(WireBlocks<'a>),
}
#[derive(Serialize)]
struct WireContent<'a> {
    text: String,
    objects: &'a InlineObjects,
    marks: &'a [MarkSpan],
}
impl Serialize for InlineObjects {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        self.visit(|pos, obj| seq.serialize_element(&(pos, obj)))?;
        seq.end()
    }
}
struct WireAttrs<'a>(&'a std::collections::BTreeMap<SmolStr, String>);
impl Serialize for WireAttrs<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(k, v)| (k.as_str(), v)))
    }
}
struct WireBlocks<'a>(&'a [Block], DecodeLimits);
impl Serialize for WireBlocks<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct WireRecord<'a> {
            kind: &'a BlockKind,
            attrs: WireAttrs<'a>,
            content: WireContent<'a>,
            children: usize,
        }
        let mut seq = serializer.serialize_seq(None)?;
        let mut remaining = self.1.max_blocks;
        let mut stack = vec![self.0.iter()];
        while let Some(iter) = stack.last_mut() {
            let Some(block) = iter.next() else {
                stack.pop();
                continue;
            };
            if remaining == 0 || block.content.len() > self.1.max_bytes {
                return Err(serde::ser::Error::custom("clipboard limit exceeded"));
            }
            remaining -= 1;
            seq.serialize_element(&WireRecord {
                kind: &block.kind,
                attrs: WireAttrs(&block.attrs),
                content: WireContent::encode(&block.content),
                children: block.children.len(),
            })?;
            if !block.children.is_empty() {
                stack.push(block.children.iter());
            }
        }
        seq.end()
    }
}
struct CappedWriter(Vec<u8>, usize);
impl io::Write for CappedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
enum Slice {
    Inline(Content),
    Blocks(Vec<Record>),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    kind: BlockKind,
    attrs: std::collections::BTreeMap<String, String>,
    content: Content,
    children: usize,
}
#[derive(Deserialize)]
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
impl<'a> WireContent<'a> {
    fn encode(i: &'a InlineContent) -> Self {
        Self {
            text: i.text(),
            objects: i.objects(),
            marks: i.marks().spans(),
        }
    }
}
impl Content {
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
        self.encode_bounded(DecodeLimits::UNBOUNDED)
    }
    /// Stream the versioned envelope within the receiving decoder's limits.
    pub fn encode_bounded(&self, limits: DecodeLimits) -> Result<Vec<u8>> {
        let slice = match self {
            Self::Inline(c) => {
                if c.len() > limits.max_bytes {
                    return Err(DocError::Clipboard);
                }
                WireSlice::Inline(WireContent::encode(c))
            }
            Self::Blocks(blocks) | Self::Fragment(blocks, _) => {
                if blocks.len() > limits.max_blocks {
                    return Err(DocError::Clipboard);
                }
                for b in blocks {
                    if !b.kind.flow() {
                        return Err(Schema);
                    }
                    b.validate(1, limits.max_depth)?;
                }
                WireSlice::Blocks(WireBlocks(blocks, limits))
            }
        };
        let edges = match self {
            Self::Fragment(blocks, e) => {
                e.validate(blocks)?;
                Some(*e)
            }
            _ => None,
        };
        let mut out = CappedWriter(Vec::new(), limits.max_bytes);
        serde_json::to_writer(
            &mut out,
            &Envelope {
                version: if edges.is_some() { 2 } else { 1 },
                edges,
                slice,
            },
        )
        .map_err(|_| DocError::Clipboard)?;
        Ok(out.0)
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
    fn bounded_encoders_accept_exact_limits_and_reject_expansion() {
        let slice = DocSlice::Blocks(vec![
            Block::new(BlockKind::Quote, "<&\n")
                .with_children(vec![Block::new(BlockKind::Paragraph, "\0\"中")]),
        ]);
        let mut limits = DecodeLimits::default();
        let encoded = slice.encode().unwrap();
        limits.max_bytes = encoded.len();
        limits.max_blocks = 2;
        limits.max_depth = 2;
        assert_eq!(slice.encode_bounded(limits).unwrap(), encoded);
        limits.max_bytes -= 1;
        assert_eq!(slice.encode_bounded(limits), Err(DocError::Clipboard));
        limits.max_bytes += 1;
        limits.max_blocks = 1;
        assert_eq!(slice.encode_bounded(limits), Err(DocError::Clipboard));
        limits.max_blocks = 2;
        limits.max_depth = 1;
        assert_eq!(slice.encode_bounded(limits), Err(DocError::Depth));
        #[cfg(feature = "html")]
        {
            let html = slice.to_html();
            assert!(html.contains("&lt;&amp;<br>"));
            assert!(slice.to_html_bounded(html.len() - 1).is_none());
            assert_eq!(slice.to_html_bounded(html.len()), Some(html));
        }
        let text = slice.plain_text();
        assert!(slice.plain_text_bounded(text.len() - 1).is_none());
        assert_eq!(slice.plain_text_bounded(text.len()), Some(text));
    }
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
