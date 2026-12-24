use super::{FxHashMap, RowKey, UiValue, same_selection};

pub(in crate::runtime) const LOCAL_CHIP_ITEMS: &str = "local-chip-items";
pub(in crate::runtime) const SELECTED_LABELS: &str = "selected_labels";

#[derive(Debug, Default)]
pub(in crate::runtime) struct SelectedLabels {
    source: UiValue,
    index: FxHashMap<RowKey, UiValue>,
    selection: UiValue,
    value: UiValue,
}

impl SelectedLabels {
    pub(in crate::runtime) fn value(&self) -> &UiValue {
        &self.value
    }

    pub(super) fn set_source(&mut self, source: UiValue) {
        if !same_selection(&self.source, &source) {
            self.index = index_labels(&source);
            self.source = source;
            self.selection = UiValue::Null;
            self.value = UiValue::Null;
        }
    }

    pub(super) fn sync(&mut self, selection: &UiValue) {
        if !same_selection(&self.selection, selection) {
            self.value = Self::sample(Some(self), &self.source, selection);
            self.selection = selection.clone();
        }
    }

    pub(in crate::runtime) fn sample(
        previous: Option<&Self>,
        source: &UiValue,
        selection: &UiValue,
    ) -> UiValue {
        let (Some(_), Some(keys)) = (source.as_list(), selection.as_list()) else {
            return UiValue::Null;
        };
        if let Some(previous) = previous.filter(|previous| same_selection(&previous.source, source))
        {
            if same_selection(&previous.selection, selection) {
                previous.value.clone()
            } else {
                labels_for(keys, &previous.index)
            }
        } else {
            labels_for(keys, &index_labels(source))
        }
    }
}

fn index_labels(source: &UiValue) -> FxHashMap<RowKey, UiValue> {
    source
        .as_list()
        .unwrap_or_default()
        .iter()
        .filter_map(|item| {
            let fields = item.as_object()?;
            let key = RowKey::from_value(fields.get("id")?)?;
            let label = fields.get("label")?;
            label.as_str()?;
            Some((key, label.clone()))
        })
        .collect()
}

fn labels_for(keys: &[UiValue], index: &FxHashMap<RowKey, UiValue>) -> UiValue {
    UiValue::List(
        keys.iter()
            .map(|key| {
                RowKey::from_value(key)
                    .and_then(|key| index.get(&key).cloned())
                    .unwrap_or_default()
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_samples_reuse_the_projection_for_typed_and_off_page_keys() {
        use std::{hint::black_box, sync::Arc};

        let rows = (0..300).map(|id| {
            UiValue::Object(Arc::new(
                [
                    ("id".into(), UiValue::I64(id)),
                    ("label".into(), format!("label {id}").into()),
                ]
                .into(),
            ))
        });
        let source = UiValue::List(rows.collect());
        let selection =
            UiValue::List([UiValue::I64(299), UiValue::U64(299), UiValue::I64(0)].into());
        let mut labels = SelectedLabels::default();
        labels.set_source(source.clone());
        labels.sync(&selection);
        assert_eq!(
            labels.value().as_list().unwrap(),
            &["label 299".into(), UiValue::Null, "label 0".into()]
        );
        let idle = allocation_counter::measure(|| {
            for _ in 0..64 {
                labels.sync(black_box(&selection));
                black_box(SelectedLabels::sample(Some(&labels), &source, &selection));
            }
        });
        assert_eq!(idle.bytes_total, 0, "{idle:?}");
    }
}
