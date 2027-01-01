use rustc_hash::FxHashSet;

use super::TagSpec;
use crate::{
    ValueKind,
    blueprint::{Parsed, SourceSpan as Span, fail, invalid},
    schema::{PortKind, PropType},
};

pub(super) fn validate_control_descriptors(tags: &[TagSpec]) -> Parsed<()> {
    for (index, tag) in tags.iter().enumerate() {
        if tags[..index]
            .iter()
            .any(|prior| prior.same_id(tag) && !prior.is_compatible_with(tag))
        {
            return fail(
                Span::default(),
                format!("conflicting descriptors for tag `{}`", tag.tag),
            );
        }
        for part in tag.parts() {
            crate::schema::descriptor::part_counts(part)
                .map_err(|error| invalid(Span::default(), error.to_string()))?;
        }
        let authoring = tag
            .try_authoring_descriptor()
            .map_err(|error| invalid(Span::default(), error.to_string()))?;
        if let Some(descriptor) = &authoring {
            descriptor
                .try_canonical_json()
                .map_err(|error| invalid(Span::default(), error.to_string()))?;
        }
        if !tag.property_coercions.is_empty()
            || !tag.port_domains.is_empty()
            || !tag.template_ref_props.is_empty()
            || tag.virtual_source_policy != crate::schema::VirtualSourcePolicy::Adapter
            || tag.reset_contract.is_some()
            || tag.root_part.is_some()
            || tag.adapters.is_some()
        {
            let descriptor = match authoring {
                Some(descriptor) => descriptor,
                None => tag
                    .try_descriptor("fret", 1, tag.tag)
                    .map_err(|error| invalid(Span::default(), error.to_string()))?,
            };
            crate::schema::validate_descriptor(&descriptor)
                .map_err(|error| invalid(Span::default(), error.to_string()))?;
        }
        let mut projections = FxHashSet::default();
        for projection in tag.projections() {
            if !projections.insert(projection.part()) {
                return fail(
                    Span::default(),
                    format!(
                        "`{}` has duplicate projections for {:?}",
                        tag.tag,
                        projection.part()
                    ),
                );
            }
        }
        for port in tag
            .ports()
            .iter()
            .filter(|port| port.kind() != PortKind::Action)
        {
            if port.phase() == crate::schema::PortPhase::Presence
                && (port.kind() != PortKind::Bool
                    || !tag.property(port.name()).is_some_and(|prop| {
                        matches!(
                            prop.kind(),
                            PropType::Bool | PropType::Value(ValueKind::Bool)
                        )
                    }))
            {
                return fail(
                    Span::default(),
                    format!(
                        "`{}` has an invalid presence port `{}`",
                        tag.tag,
                        port.name()
                    ),
                );
            }
            if let Some(name) = port.default_prop()
                && (name == port.name()
                    || !tag
                        .property(name)
                        .zip(tag.property(port.name()))
                        .is_some_and(|(default, value)| default.kind() == value.kind()))
            {
                return fail(
                    Span::default(),
                    format!(
                        "`{}` port `{}` has invalid default_prop `{name}`",
                        tag.tag,
                        port.name()
                    ),
                );
            }
        }
        let metadata = tag.control_metadata();
        let references = [
            ("focus_owner", metadata.focus_owner),
            (
                "active_descendant_target",
                metadata.active_descendant_target,
            ),
        ]
        .into_iter()
        .filter_map(|(field, part)| Some((field, part?)))
        .chain(
            metadata
                .keyed_parts
                .iter()
                .map(|&part| ("keyed_parts", part)),
        )
        .chain(
            tag.projections()
                .iter()
                .filter_map(|projection| Some(("projections", projection.part()?))),
        );
        for (field, part) in references {
            if !tag.parts().iter().any(|declared| declared.name() == part.0) {
                return fail(
                    Span::default(),
                    format!(
                        "`{}` control descriptor `{field}` references undeclared part `{}`",
                        tag.tag, part.0,
                    ),
                );
            }
        }
        for part in tag
            .parts()
            .iter()
            .filter(|part| part.paired_key().is_some())
        {
            let counterpart = part.paired_key().unwrap_or_default();
            if counterpart == part.name()
                || ![part.name(), counterpart]
                    .into_iter()
                    .all(|name| metadata.keyed_parts.iter().any(|part| part.0 == name))
            {
                return fail(
                    Span::default(),
                    format!(
                        "`{}` has invalid keyed-part pairing `{}` / `{counterpart}`",
                        tag.tag,
                        part.name()
                    ),
                );
            }
        }
    }
    Ok(())
}
