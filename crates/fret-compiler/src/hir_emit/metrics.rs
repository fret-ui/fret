//! Canonical text metric columns and first-use pool indexing.
use super::*;
use emit::pools::{Metric, MetricValue, Metrics};
impl Image {
    pub(super) fn metric(&mut self, name: &str, value: &Expr, pkg: PackageId) -> Result<()> {
        let mut row = Metrics::default();
        let token = match value.kind {
            E::Load {
                opcode: OP_LOAD_TOKEN,
                a,
                b,
            } if a >= 2 => Some((u32::from(a) << 16) | u32::from(b)),
            _ => None,
        };
        if name == "text_style" {
            let Some(address) = token else { return Ok(()) };
            for (field, col) in Metric::ALL.into_iter().zip(&mut row.0) {
                if let Some(member) = field.style_index() {
                    *col = MetricValue::TextStyleField { address, member };
                }
            }
        } else if let Some(field) = Metric::named(name) {
            let col = Metric::ALL
                .into_iter()
                .zip(&mut row.0)
                .find_map(|(f, v)| (f == field).then_some(v))
                .ok_or(INVALID)?;
            *col = if let Some(address) = token {
                MetricValue::Token(address)
            } else {
                let (unit, bits) = match (field, &value.kind) {
                    (Metric::FontFamily, E::Constant(Constant::String(s))) => {
                        let Some(&id) = self.fonts.get(&(pkg, s.clone())) else {
                            return Ok(());
                        };
                        (0, id)
                    }
                    (Metric::Lang, E::Constant(Constant::String(s))) => (
                        0,
                        count(self.locales.iter().position(|l| l == s).ok_or(INVALID)?)?,
                    ),
                    (Metric::FontSize | Metric::LetterSpacing, E::Constant(Constant::Bits(n)))
                        if value.ty == TY_LENGTH_ID =>
                    {
                        let (u, b) = crate::typecheck::expr::length_parts(*n);
                        (u8::try_from(u).map_err(|_| CAP)?, b)
                    }
                    (Metric::FontWeight, E::Constant(Constant::Bits(n)))
                        if value.ty == TY_INT_ID =>
                    {
                        (0, u32::try_from(*n).map_err(|_| CAP)?)
                    }
                    (Metric::LineHeight, E::Constant(Constant::Bits(n)))
                        if value.ty == TY_RATIO_SCALE_ID =>
                    {
                        (0, (f64::from_bits(*n) as f32).to_bits())
                    }
                    (Metric::Lang, _) if value.ty == TY_NULL_LITERAL => (0, 0),
                    (_, E::Constant(Constant::Bits(n))) if value.ty == TY_U64_ID => {
                        let Some(index) = field
                            .variants()
                            .iter()
                            .position(|s| blake3_64(s.as_bytes()) == *n)
                        else {
                            return Ok(());
                        };
                        (0, count(index)?)
                    }
                    _ => return Ok(()),
                };
                MetricValue::Literal { unit, bits }
            };
        } else {
            return Ok(());
        }
        let next = count(self.metrics.len())?;
        let id = *self.metric_ids.entry(row).or_insert_with(|| {
            self.metrics.push(row);
            next
        });
        self.metric_refs.insert(count(self.dags.len())?, id);
        Ok(())
    }
    pub(super) fn finish_metrics(&self) -> Result<Section> {
        let n = count(self.metrics.len())?;
        let mut bytes = Vec::new();
        words(&mut bytes, [n, 0, 0, 0]);
        for row in &self.metrics {
            row.write(&mut bytes);
        }
        Ok(section(SectionKind::TextMetricsPool, n, bytes))
    }
}
