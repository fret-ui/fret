//! Canonical text metric columns and first-use pool indexing.
use super::*;
use emit::pools::{Metric, MetricValue, Metrics, variant_index_types};

impl Image {
    pub(super) fn metric_binding(
        &mut self,
        dag: u32,
        name: &str,
        value: &Expr,
        pkg: PackageId,
        role: BundleRole,
        font_count: u32,
    ) -> Result<bool> {
        let mut row = Metrics::default();
        if let Some(field) = Metric::named(name) {
            let col = Metric::ALL
                .into_iter()
                .zip(&mut row.0)
                .find_map(|(f, v)| (f == field).then_some(v))
                .ok_or(INVALID)?;
            let Some(val) = self.metric_field(field, value, pkg, role)? else {
                return Ok(false);
            };
            *col = val;
        } else if name == "text_style" {
            if let E::Load {
                opcode: OP_LOAD_TOKEN,
                a,
                b,
            } = value.kind
                && a >= 2
            {
                let Some(address) = self.pools.text_style_token(a, b, value.ty)? else {
                    return Ok(false);
                };
                for (field, col) in Metric::ALL.into_iter().zip(&mut row.0) {
                    if let Some(member) = field.style_index() {
                        *col = MetricValue::TextStyleField { address, member };
                    }
                }
            } else {
                let prev_calcs = self.pools.calcs_len();
                let Some(record) = self.style_record(value, pkg, role)? else {
                    self.pools.truncate_calcs(prev_calcs);
                    return Ok(false);
                };
                row = record;
            }
        } else {
            return Ok(false);
        }
        let mut slots = row.style_slots();
        if let MetricValue::Literal { unit, .. } = row.0[3] {
            slots[1][3] = u32::from(unit);
        }
        self.verify_text_style_slots(role, font_count, slots)?;
        let next = count(self.metrics.len())?;
        let id = *self.metric_ids.entry(row).or_insert_with(|| {
            self.metrics.push(row);
            next
        });
        self.metric_refs.insert(dag, id);
        Ok(true)
    }

    fn style_record(
        &mut self,
        expr: &Expr,
        pkg: PackageId,
        role: BundleRole,
    ) -> Result<Option<Metrics>> {
        let E::Composite { slots } = &expr.kind else {
            return Ok(None);
        };
        let members = self.types.get(expr.ty).ok_or(INVALID)?.members.clone();
        let mut metrics = Metrics::default();
        for (index, expr) in slots {
            let (name, _) = members.get(usize::from(*index)).ok_or(INVALID)?;
            let Some((field, slot)) =
                Metric::ALL
                    .into_iter()
                    .zip(&mut metrics.0)
                    .find(|(field, _)| {
                        *field != Metric::TextAlign && Metric::named(name.as_str()) == Some(*field)
                    })
            else {
                return Ok(None);
            };
            let Some(val) = self.metric_field(field, expr, pkg, role)? else {
                return Ok(None);
            };
            *slot = val;
        }
        Ok(Some(metrics))
    }

    fn metric_field(
        &mut self,
        field: Metric,
        value: &Expr,
        pkg: PackageId,
        role: BundleRole,
    ) -> Result<Option<MetricValue>> {
        if field == Metric::LineHeight
            && let E::Field {
                receiver, index: 3, ..
            } = &value.kind
            && Some(receiver.ty) == self.text_style_ty
            && let E::Load {
                opcode: OP_LOAD_TOKEN,
                a,
                b,
            } = receiver.kind
        {
            return Ok(self
                .pools
                .text_style_token(a, b, receiver.ty)?
                .map(|address| MetricValue::TextStyleField { address, member: 3 }));
        }
        if let E::Load {
            opcode: OP_LOAD_TOKEN,
            a,
            b,
        } = value.kind
            && a >= 2
        {
            return Ok(self
                .pools
                .accepts_metric_token(&self.types, field, a, b, value.ty)?
                .map(MetricValue::Token));
        }
        let bits = match field {
            Metric::FontSize | Metric::LetterSpacing | Metric::LineHeight
                if value.ty == TY_LENGTH_ID =>
            {
                let previous = self.pools.calcs_len();
                let Some((unit, bits)) = self.pools.metric_length(value, role)? else {
                    return Ok(None);
                };
                // The interned TextStyle ABI has no percentage basis. Route
                // relative node overrides through evaluated font metrics.
                if u32::from(unit) == crate::model::expr::LENGTH_PERCENT
                    || (u32::from(unit) == LEN_TAG_STATIC_CALC
                        && self
                            .pools
                            .calc_flags(bits)
                            .is_some_and(|(percent, _)| percent))
                {
                    self.pools.truncate_calcs(previous);
                    return Ok(None);
                }
                return Ok(Some(MetricValue::Literal { unit, bits }));
            }
            Metric::FontSize | Metric::LetterSpacing => return Ok(None),
            Metric::FontFamily => {
                let E::Constant(Constant::String(s)) = &value.kind else {
                    return Ok(None);
                };
                if value.ty != TY_STRING_ID {
                    return Ok(None);
                }
                *self.fonts.get(&(pkg, s.clone())).ok_or(INVALID)?
            }
            Metric::FontWeight => {
                let E::Constant(Constant::Bits(n)) = value.kind else {
                    return Ok(None);
                };
                if value.ty != TY_INT_ID {
                    return Ok(None);
                }
                u32::from(u16::try_from(n).map_err(|_| LoadError::ModPolicyOrBoundsViolation)?)
            }
            Metric::LineHeight => {
                let E::Constant(Constant::Bits(n)) = value.kind else {
                    return Ok(None);
                };
                if value.ty != TY_RATIO_SCALE_ID {
                    return Ok(None);
                }
                (f64::from_bits(n) as f32).to_bits()
            }
            Metric::Lang if value.ty == TY_NULL_LITERAL => 0,
            Metric::Lang => {
                let E::Constant(Constant::String(s)) = &value.kind else {
                    return Ok(None);
                };
                if value.ty & !NULLABLE_TYPE_BIT != TY_STRING_ID {
                    return Ok(None);
                }
                let locale = self.locales.iter().position(|l| l == s).ok_or(INVALID)?;
                u32::from(u16::try_from(locale).map_err(|_| CAP)?)
            }
            _ => {
                let Some(index) = variant_index_types(value, field.variants(), &self.types) else {
                    return Ok(None);
                };
                u32::from(index)
            }
        };
        Ok(Some(MetricValue::Literal { unit: 0, bits }))
    }

    pub(super) fn verify_text_style_slots(
        &self,
        role: BundleRole,
        font_count: u32,
        slots: [[u32; 4]; 4],
    ) -> Result<()> {
        TextStyleTokenSlots::decode_verify_and_relocate(
            slots,
            font_count,
            count(self.pools.calcs_len())?,
            &PoolRelocationBase::default(),
            role,
            |id| (usize::from(id) < self.locales.len()).then_some(id),
            |id| self.pools.calc_flags(id),
        )?;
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

#[test]
fn text_style_ordinals_match_the_interned_metric_pool() {
    for (i, prop) in crate::model::types::TEXT_STYLE_FIELDS
        .into_iter()
        .enumerate()
    {
        assert!(prop.abi_type().is_some());
        assert_eq!(
            Metric::named(prop.as_str()).and_then(Metric::style_index),
            Some(i as u8)
        );
    }
}

/// A dynamic choice between interned styles selects their schema/slot address.
/// Resolve the address against the active theme only after the choice is made.
pub(super) fn style_selection(value: &Expr) -> Option<Expr> {
    value
        .map_branches(
            |node| match node.kind {
                E::Load {
                    opcode: OP_LOAD_TOKEN,
                    a,
                    b,
                } if a >= 2 => Ok(Some(crate::model::expr::load(
                    TY_U64_ID,
                    OP_LOAD_TOKEN,
                    a,
                    b,
                ))),
                // Preserve opaque handles passed as structural style parameters.
                E::Load {
                    opcode: OP_LOAD_PARAM,
                    ..
                } => Ok(Some(node.clone())),
                E::Branch { .. } => Ok(None),
                _ => Err(()),
            },
            |condition, yes, no| {
                if yes.ty != no.ty {
                    return Err(());
                }
                Ok(expression::branch(condition, yes, no))
            },
        )
        .ok()
}

#[test]
fn dynamic_style_dag_selects_handles_without_field_reads() -> Result<()> {
    use crate::model::expr::load;
    let token = |slot| load(FIRST_NOMINAL_TYPE_ID, OP_LOAD_TOKEN, 2, slot);
    let choice = expression::branch(load(TY_BOOL_ID, OP_LOAD_STATE, 1, 0), token(1), token(2));
    let dag = style_selection(&choice).ok_or(INVALID)?;
    assert_eq!(dag.ty, TY_U64_ID);
    assert_eq!(
        dag.preorder()
            .filter(|e| matches!(
                e.kind,
                E::Load {
                    opcode: OP_LOAD_TOKEN,
                    ..
                }
            ))
            .count(),
        2
    );
    assert_eq!(dag.preorder().count(), 4);
    assert!(dag.preorder().all(|e| !matches!(e.kind, E::Field { .. })));
    Ok(())
}

#[test]
fn style_parameter_dag_preserves_opaque_handle() -> Result<()> {
    let parameter = crate::model::expr::load(FIRST_NOMINAL_TYPE_ID, OP_LOAD_PARAM, 4, 0);
    let dag = style_selection(&parameter).ok_or(INVALID)?;
    assert_eq!(dag.ty, parameter.ty);
    assert_eq!(dag.preorder().count(), 1);
    assert!(matches!(
        dag.kind,
        E::Load {
            opcode: OP_LOAD_PARAM,
            a: 4,
            b: 0
        }
    ));
    Ok(())
}
