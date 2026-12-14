use std::{collections::BTreeSet, fmt};

use fret_core::SeatId;
use fret_data::patch::valid_input_role;
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};

pub(crate) struct InputRoles(pub(crate) Vec<(String, SeatId)>);

impl<'de> Deserialize<'de> for InputRoles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InputRoleVisitor;

        impl<'de> Visitor<'de> for InputRoleVisitor {
            type Value = InputRoles;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("unique Fret input role names mapped to unsigned 32-bit seats")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<InputRoles, M::Error> {
                let mut roles = Vec::new();
                let mut seen = BTreeSet::new();
                while let Some((name, seat)) = map.next_entry::<String, u32>()? {
                    if !valid_input_role(&name) {
                        return Err(de::Error::custom(format!("invalid input role `{name}`")));
                    }
                    if !seen.insert(name.clone()) {
                        return Err(de::Error::custom(format!("duplicate input role `{name}`")));
                    }
                    roles.push((name, SeatId(seat)));
                }
                Ok(InputRoles(roles))
            }
        }

        deserializer.deserialize_map(InputRoleVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::{
        IntoDeserializer,
        value::{Error, MapDeserializer},
    };

    fn roles<'de, T: IntoDeserializer<'de, Error>>(
        entries: impl IntoIterator<Item = (&'de str, T)>,
    ) -> Result<InputRoles, Error> {
        InputRoles::deserialize(MapDeserializer::new(entries.into_iter()))
    }

    #[test]
    fn preserves_valid_seats_and_rejects_duplicate_or_invalid_names() {
        assert_eq!(
            roles([("pilot", u32::MAX), ("_seat2", 0)]).unwrap().0,
            [
                ("pilot".into(), SeatId(u32::MAX)),
                ("_seat2".into(), SeatId(0))
            ]
        );
        assert!(roles([("pilot", 1u32), ("pilot", 2)]).is_err());
        for name in ["", "pilot.gunner", "seat-name", "2pilot", "with space"] {
            assert!(roles([(name, 1u32)]).is_err(), "{name:?}");
        }
    }

    #[test]
    fn rejects_non_integer_and_out_of_range_seats() {
        assert!(roles([("pilot", -1i64)]).is_err());
        assert!(roles([("pilot", u64::from(u32::MAX) + 1)]).is_err());
        assert!(roles([("pilot", 1.5f64)]).is_err());
        assert!(roles([("pilot", "1")]).is_err());
    }
}
