//! Check keys before reading their values and stop at the first excess byte.
use super::*;
use serde::{
    Deserialize, Deserializer,
    de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor},
};
use std::fmt;

impl PanelArchive {
    /// Decodes and validates panel data under explicit resource limits.
    pub fn decode<'de, D: Deserializer<'de>>(
        decoder: D,
        limits: PanelArchiveLimits,
    ) -> Result<Self, PanelArchiveError> {
        let mut input = Input {
            limits,
            used: 0,
            failure: None,
        };
        decoder.deserialize_seq(&mut input).map_err(|error| {
            input
                .failure
                .unwrap_or_else(|| PanelArchiveError::Decode(error.to_string()))
        })
    }
}
impl<'de> Deserialize<'de> for PanelArchive {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        Self::decode(decoder, PanelArchiveLimits::default()).map_err(D::Error::custom)
    }
}
struct Input {
    limits: PanelArchiveLimits,
    used: usize,
    failure: Option<PanelArchiveError>,
}
impl Input {
    fn reject<E: Error>(&mut self, error: PanelArchiveError) -> E {
        let message = E::custom(&error);
        self.failure = Some(error);
        message
    }
}
impl<'de> Visitor<'de> for &mut Input {
    type Value = PanelArchive;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("layout, panel map and version")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let layout = seq
            .next_element()?
            .ok_or_else(|| A::Error::missing_field("layout"))?;
        let panels = seq
            .next_element_seed(Map(self))?
            .ok_or_else(|| A::Error::missing_field("panels"))?;
        let version = seq.next_element()?;
        if version.is_some() && seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
            return Err(A::Error::invalid_length(4, &self));
        }
        PanelArchive::validate(layout, panels, version, self.limits).map_err(|e| self.reject(e))
    }
}
struct Map<'a>(&'a mut Input);
impl<'de> DeserializeSeed<'de> for Map<'_> {
    type Value = Descriptors;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}
impl<'de> Visitor<'de> for Map<'_> {
    type Value = Descriptors;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("panel map")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut panels = Descriptors::new();
        while let Some(key) = map.next_key::<ExternalKey>()? {
            if key.as_str().trim().is_empty() {
                return Err(self.0.reject(PanelArchiveError::EmptyId));
            }
            if panels.contains_key(&key) {
                return Err(self.0.reject(PanelArchiveError::Duplicate(key)));
            }
            if panels.len() >= self.0.limits.max_panels {
                return Err(self.0.reject(PanelArchiveError::PanelCount));
            }
            let panel = map.next_value_seed(Descriptor(self.0))?;
            panels.insert(key, panel);
        }
        Ok(panels)
    }
}
struct Descriptor<'a>(&'a mut Input);
impl<'de> DeserializeSeed<'de> for Descriptor<'_> {
    type Value = PanelState;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_tuple(3, self)
    }
}
impl<'de> Visitor<'de> for Descriptor<'_> {
    type Value = PanelState;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("panel kind, state version and bytes")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let kind: String = seq
            .next_element()?
            .ok_or_else(|| A::Error::missing_field("kind"))?;
        if kind.trim().is_empty() {
            return Err(self.0.reject(PanelArchiveError::EmptyKind));
        }
        let version = seq
            .next_element()?
            .ok_or_else(|| A::Error::missing_field("state version"))?;
        let bytes = seq
            .next_element_seed(Payload(self.0))?
            .ok_or_else(|| A::Error::missing_field("payload"))?;
        PanelState::with_limits(kind, version, bytes, self.0.limits).map_err(|e| self.0.reject(e))
    }
}
struct Payload<'a>(&'a mut Input);
impl<'de> DeserializeSeed<'de> for Payload<'_> {
    type Value = Vec<u8>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_seq(self)
    }
}
impl<'de> Visitor<'de> for Payload<'_> {
    type Value = Vec<u8>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("opaque bytes")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut bytes = Vec::new();
        while let Some(byte) = seq.next_element()? {
            if bytes.len() >= self.0.limits.max_payload_bytes {
                return Err(self.0.reject(PanelArchiveError::Payload));
            }
            if self.0.used >= self.0.limits.max_total_bytes {
                return Err(self.0.reject(PanelArchiveError::Total));
            }
            bytes.push(byte);
            self.0.used += 1;
        }
        Ok(bytes)
    }
}
