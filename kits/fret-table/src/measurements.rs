use std::collections::HashMap;

use gridloom_core::{MeasureTarget, MeasurementKey, OccurrenceId};

use crate::{
    Table, TableRow, TableRowKey,
    rows::data_index,
    source::{RawRows, RowSource, TABLE_SOURCE},
    viewport::{px, size_subpx},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MeasurementRevision {
    content: u64,
    width_typography: u64,
}

#[derive(Debug, Default)]
pub(crate) struct MeasurementState {
    enabled: bool,
    revision: MeasurementRevision,
    viewport_width: Option<f64>,
    driving_width_signature: Option<u64>,
    inputs: HashMap<MeasureTarget, MeasurementInputs>,
}

/// Host measurement inputs, not effective heights. Gridloom owns the measured sizes.
#[derive(Debug)]
struct MeasurementInputs {
    key: MeasurementKey,
    shape: RowShape,
    estimate_floor: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowShape {
    depth: usize,
    has_children: bool,
    expanded: bool,
}

impl From<&TableRow> for RowShape {
    fn from(row: &TableRow) -> Self {
        Self {
            depth: row.depth,
            has_children: row.has_children,
            expanded: row.expanded,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum MeasurementSource {
    Cells { complete: bool },
    Report,
}

impl Table {
    /// Returns the default height in logical pixels before per-row overrides.
    pub fn row_height(&self) -> f32 {
        px(u64::from(self.engine.default_row_height_subpx())) as f32
    }

    /// Sets a positive finite row height and reports whether it changed.
    pub fn set_row_height(&mut self, height: f32) -> bool {
        let Some(height) = row_height_subpx(height) else {
            return false;
        };
        self.prepare_rows();
        let source = RowSource::new(&self.raw, &self.fields, &self.filters);
        let changed = self
            .engine
            .set_default_row_height_with_source(&source, height)
            .expect("validated row height and source");
        self.geometry_changed(changed);
        changed
    }

    /// Overrides a data row's height or clears the override. Updates take effect on the next window.
    pub fn resize_row(&mut self, key: &str, height: Option<f32>) -> bool {
        let Some(id) = self.raw.id(key) else {
            return false;
        };
        let height = match height {
            Some(height) => {
                let Some(height) = row_height_subpx(height) else {
                    return false;
                };
                Some(height)
            }
            None => None,
        };
        if self.resize_requests.get(&id).copied() == height {
            return false;
        }
        self.prepare_rows();
        let source = RowSource::new(&self.raw, &self.fields, &self.filters);
        let target = OccurrenceId::from_flat_row(id);
        if let Some(height) = height {
            self.engine
                .set_row_height_override_with_source(&source, target, height)
                .expect("validated row height and source");
            self.resize_requests.insert(id, height);
        } else {
            self.engine
                .clear_row_height_override_with_source(&source, target)
                .expect("validated row height and source");
            self.resize_requests.remove(&id);
        }
        self.geometry_changed(true);
        true
    }

    /// Enables resident height measurement for mounted cells. `row_height` estimates
    /// unmeasured rows, and an explicit `resize_row` override takes precedence.
    pub fn set_measure_row_heights(&mut self, enabled: bool) {
        if enabled != self.measurements.enabled {
            self.measurements.enabled = enabled;
            self.engine.set_auto_invalidate_height_driving(enabled);
            self.invalidate_row_measurements();
        }
    }

    /// Invalidates natural sizes after a typography or other external measurement change.
    /// Table viewport width, column width, and column visibility changes do this automatically.
    pub fn invalidate_row_measurements(&mut self) {
        self.prepare_measurement_source();
        let state = &mut self.measurements;
        state.revision.width_typography = state.revision.width_typography.wrapping_add(1);
        state.driving_width_signature = state
            .enabled
            .then(|| self.engine.height_driving_width_signature());
        if !state.inputs.is_empty() {
            let source = RowSource::new(&self.raw, &self.fields, &self.filters);
            self.engine
                .clear_row_measurements_with_source(&source)
                .expect("validated row source");
            state.inputs.clear();
        }
    }

    pub(crate) fn sync_column_measurements(&mut self) {
        if self.measurements.enabled
            && self.measurements.driving_width_signature
                != Some(self.engine.height_driving_width_signature())
        {
            self.invalidate_row_measurements();
        }
    }

    pub(crate) fn update_measurement_width(&mut self, width: f64) {
        let (_, width) = crate::viewport::normalize_viewport_extent(width);
        if self.measurements.enabled
            && self.measurements.viewport_width.replace(width) != Some(width)
        {
            self.prepare_measurement_source();
            let state = &mut self.measurements;
            state.revision.width_typography = state.revision.width_typography.wrapping_add(1);
            if !state.inputs.is_empty() {
                let source = RowSource::new(&self.raw, &self.fields, &self.filters);
                self.engine
                    .invalidate_row_measurements_except_width_sig_with_source(
                        &source,
                        state.revision.width_typography,
                    )
                    .expect("validated row source");
                state.inputs.clear();
            }
        }
    }

    fn prepare_measurement_source(&mut self) {
        if !self.measurements.inputs.is_empty()
            && self
                .engine
                .prepared()
                .is_some_and(|view| view.validate_lease(&self.source()).is_err())
        {
            self.prepare_rows();
        }
    }

    pub(crate) fn measurement_revision(&self) -> Option<MeasurementRevision> {
        self.measurements
            .enabled
            .then_some(self.measurements.revision)
    }

    pub(crate) fn retire_row_heights(&mut self, next: &RawRows) {
        self.resize_requests.retain(|&id, _| {
            if next.by_id(id).is_some() {
                true
            } else {
                let source = RowSource::new(&self.raw, &self.fields, &self.filters);
                self.engine
                    .clear_row_height_override_with_source(&source, OccurrenceId::from_flat_row(id))
                    .expect("validated row source");
                false
            }
        });
        let _ = self.measurements.advance_content();
        let source = RowSource::new(&self.raw, &self.fields, &self.filters);
        let engine = &mut self.engine;
        let raw = &self.raw;
        self.measurements.inputs.retain(|target, _| {
            let keep = match *target {
                MeasureTarget::Data(id) => {
                    raw.by_id(gridloom_core::RowId(id.0)) == next.by_id(gridloom_core::RowId(id.0))
                }
                _ => false,
            };
            if !keep {
                engine
                    .clear_row_measurement_with_source(&source, *target)
                    .expect("validated row source");
            }
            keep
        });
    }

    pub(crate) fn revalidate_measurement_shapes(&mut self) -> bool {
        let _ = self.measurements.advance_content();
        let mut invalidated = false;
        let source = RowSource::new(&self.raw, &self.fields, &self.filters);
        let engine = &mut self.engine;
        let raw = &self.raw;
        let projected_rows = &self.projected_rows;
        self.measurements.inputs.retain(|target, inputs| {
            let index = match *target {
                MeasureTarget::Data(id) => raw
                    .by_id(gridloom_core::RowId(id.0))
                    .and_then(|row| data_index(raw, engine.prepared(), &row.key)),
                _ => engine
                    .prepared()
                    .and_then(|view| view.locate_display_key((*target).into()))
                    .map(|rank| rank.0 as usize),
            };
            if index.is_some_and(|index| inputs.shape != RowShape::from(&projected_rows[index])) {
                engine
                    .clear_row_measurement_with_source(&source, *target)
                    .expect("validated row source");
                invalidated = true;
                false
            } else {
                true
            }
        });
        invalidated
    }

    pub(crate) fn record_row_measurement(
        &mut self,
        key: &TableRowKey,
        height: f32,
        source: MeasurementSource,
    ) -> bool {
        let (Some(height), Some(revision), Some(index)) = (
            row_height_subpx(height),
            self.measurement_revision(),
            self.row_index(key),
        ) else {
            return false;
        };
        let target = match key {
            TableRowKey::Data(row) => MeasureTarget::Data(OccurrenceId::from_flat_row(
                self.raw.id(row).expect("projected row"),
            )),
            TableRowKey::Group { .. } => MeasureTarget::Group(self.group_ids[key]),
        };
        let shape = RowShape::from(&self.projected_rows[index]);
        let inputs = self
            .measurements
            .inputs
            .entry(target)
            .or_insert_with(|| MeasurementInputs {
                key: MeasurementKey {
                    source: TABLE_SOURCE,
                    target,
                    content_rev: revision.content,
                    width_sig: revision.width_typography,
                    indent_level: u16::try_from(shape.depth).unwrap_or(u16::MAX),
                    font_rev: 0,
                    wrap_mode: 0,
                    scale_rev: 0,
                    request_gen: 0,
                },
                shape,
                estimate_floor: 0,
            });
        let reported = matches!(source, MeasurementSource::Report);
        let height = if matches!(source, MeasurementSource::Cells { complete: false }) {
            height.max(inputs.estimate_floor)
        } else {
            height
        };
        if !reported && inputs.estimate_floor == height {
            return false;
        }
        if !self.engine.register_measurement_key(inputs.key) {
            return false;
        }
        let before = self.engine.row_axis().height_at(index as u64);
        let lease = RowSource::new(&self.raw, &self.fields, &self.filters);
        if self
            .engine
            .record_row_measurement_with_source(&lease, inputs.key, height, reported)
            .expect("validated row measurement source")
            .is_none()
        {
            return false;
        }
        inputs.estimate_floor = height;
        let changed = before != self.engine.row_axis().height_at(index as u64);
        self.geometry_changed(changed);
        changed
    }
}

impl MeasurementState {
    fn advance_content(&mut self) -> u64 {
        self.revision.content = self.revision.content.wrapping_add(1);
        self.revision.content
    }
}

fn row_height_subpx(height: f32) -> Option<u32> {
    (height.is_finite() && height > 0.0).then(|| size_subpx(f64::from(height)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ColumnDef, Row, WindowRequest};

    #[test]
    fn clearing_row_measurements_preserves_the_cap_and_manual_heights() {
        let mut table = Table::new(vec![ColumnDef::new("name", 100.0)]).unwrap();
        table.engine.set_max_measured_entries(Some(2));
        table.set_row_height(20.0);
        table.set_rows(vec![Row::new("a"), Row::new("b")]).unwrap();
        table.set_measure_row_heights(true);
        let request = WindowRequest {
            viewport: [100.0, 40.0],
            ..Default::default()
        };
        table.window(request);
        assert!(table.resize_row("b", Some(40.0)));
        assert!(table.record_row_measurement(
            &TableRowKey::Data("a".into()),
            30.0,
            MeasurementSource::Report
        ));
        assert_eq!(table.window(request).content_size[1], 70.0);

        table.invalidate_row_measurements();
        assert_eq!(table.engine().max_measured_entries(), Some(2));
        assert_eq!(table.window(request).content_size[1], 60.0);
    }
}
