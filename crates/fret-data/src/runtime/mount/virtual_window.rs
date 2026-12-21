//! Projects the admitted adapter coordinates onto retained layout nodes.

use std::collections::{BTreeMap, hash_map::Entry};

use fret_core::{
    ClipPath, Direction, NodeId, NodeStyle, OccupantId, SeatId, UiTree,
    layout::{EdgeInsets, Length, OverflowAnchor, Position},
    runtime::AxisSizing,
};
use fret_loader::{Blake3Hasher, blake3_64};
use fret_render::Rect;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::{
    DataStore, UiValue, ValueKey,
    patch::{
        AdmittedWindow, VirtualAdapterError, VirtualAdapterSnapshot, VirtualAdapters,
        VirtualAdmission, VirtualAxis, VirtualAxisSize, VirtualItemKey, VirtualKeyLease,
        VirtualRegion, VirtualRevision, WindowBudget,
    },
};

use super::{
    BundleError, MountedBundle, Retained,
    build::{VirtualRow, VirtualWindow},
    rom, style, tree_error, vm,
};

const MEASURED_WINDOWS: usize = 4;
// Match the scene-origin convention of fret-base's VirtualAxis without making
// the binary mount depend on the controller layer.
const REBASE_THRESHOLD: f64 = 131_072.0;
const SCENE_ORIGIN_SPAN: f64 = 4096.0;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Occupant {
    pub(super) row: usize,
    pub(super) column: Option<usize>,
    pub(super) key: VirtualItemKey,
}

impl Occupant {
    pub(super) fn at(admitted: &AdmittedWindow, ordinal: usize) -> Option<Self> {
        let (row, column, key) = admitted.address(ordinal)?;
        Some(Self { row, column, key })
    }

    pub(super) fn index(&self) -> Result<UiValue, BundleError> {
        let index = |index| {
            i64::try_from(index)
                .map(UiValue::I64)
                .map_err(|_| rom::INVALID)
        };
        let row = index(self.row)?;
        Ok(if let Some(column) = self.column {
            UiValue::List([row, index(column)?].into())
        } else {
            row
        })
    }

    pub(super) fn project_value(
        &self,
        value: &UiValue,
        budget: WindowBudget,
    ) -> Result<UiValue, BundleError> {
        let VirtualItemKey::Cell { row, column } = &self.key else {
            return Ok(value.clone());
        };
        let column_index = self.column.ok_or(rom::INVALID)?;
        let region = self.region(budget).ok_or(rom::INVALID)?;
        let index = |index| {
            i64::try_from(index)
                .map(UiValue::I64)
                .map_err(|_| rom::INVALID)
        };
        Ok(UiValue::List(
            [
                index(column_index)?,
                UiValue::U64(public_key(column)?),
                region.name().into(),
                index(self.row)?,
                UiValue::U64(public_key(row)?),
                value.clone(),
            ]
            .into(),
        ))
    }

    pub(super) fn region(&self, budget: WindowBudget) -> Option<VirtualRegion> {
        Some(VirtualRegion::for_axes(
            self.row < budget.frozen_rows,
            self.column? < budget.frozen_columns,
        ))
    }
}

#[derive(Clone)]
pub(crate) struct EditPin {
    lease: VirtualKeyLease,
    address: Occupant,
    editor: OccupantId,
    seat: SeatId,
    value: UiValue,
}

impl EditPin {
    pub(super) fn active(&self, tree: &UiTree) -> bool {
        self.editor.is_live_in(tree)
            && (tree
                .active_ime_editors_by_seat()
                .any(|owner| owner == (self.seat, self.editor.node))
                || (tree.focused_for_seat(self.seat) == Some(self.editor.node)
                    && tree
                        .text_edit(self.editor.node)
                        .is_some_and(|edit| edit.config().is_some())))
    }

    fn is_admitted(&self, admitted: &AdmittedWindow) -> bool {
        admitted
            .ordinal(self.address.row, self.address.column)
            .is_some()
    }
}

pub(crate) type EditPins = FxHashMap<u64, SmallVec<[EditPin; 1]>>;

impl MountedBundle {
    pub(super) fn edit_pins_expired(&self, tree: &UiTree) -> bool {
        self.virtual_windows
            .values()
            .flatten()
            .any(|window| window.edit_pins.iter().any(|pin| !pin.active(tree)))
    }

    pub(super) fn capture_edit_pins(
        &self,
        tree: &UiTree,
        id: &str,
        adapters: &VirtualAdapters,
        mode: super::reload::ReconcileMode,
        result: &mut EditPins,
    ) -> Result<(), BundleError> {
        if let Some(windows) = self.virtual_windows.get(id) {
            let Some((old, next)) = self.virtual_adapters.get(id).zip(adapters.get(id).cloned())
            else {
                return Ok(());
            };
            if old.generation() != next.generation() {
                return Ok(());
            }
            for window in windows {
                let mut ime_seats = SmallVec::<[SeatId; 2]>::new();
                // Each seat supplies one focused editable text input and at most one
                // pending IME owner in the window. Non-editable focused controls
                // (such as buttons or rows) obey the pool capacity and recycle normally.
                let focused = tree
                    .focused_seats()
                    .filter(|(_, editor)| {
                        tree.text_edit(*editor)
                            .is_some_and(|edit| edit.config().is_some())
                    })
                    .map(|(seat, editor)| (seat, editor, false));
                let composing = tree
                    .active_ime_editors_by_seat()
                    .map(|(seat, editor)| (seat, editor, true));
                for (seat, editor, ime) in focused.chain(composing) {
                    if ime && ime_seats.contains(&seat) {
                        continue;
                    }
                    let Some(index) = self.node_index(editor) else {
                        continue;
                    };
                    let Some(row) = window.rows.iter().find(|row| row.nodes.contains(&index))
                    else {
                        continue;
                    };
                    let Some(editor) = tree.occupant_id(editor) else {
                        continue;
                    };
                    let Some((row_index, column)) = adapters
                        .resolve_key_lease(id, &row.lease)
                        .map_err(BundleError::VirtualAdapter)?
                    else {
                        continue;
                    };
                    if ime {
                        ime_seats.push(seat);
                    }
                    if ime && tree.focused_for_seat(seat) == Some(editor.node) {
                        continue;
                    }
                    let value = next
                        .payload(row_index, column)
                        .or_else(|| old.payload(row.occupant.row, row.occupant.column))
                        .or_else(|| {
                            window
                                .edit_pins
                                .iter()
                                .find(|pin| pin.lease.key() == &row.occupant.key)
                                .map(|pin| &pin.value)
                        })
                        .ok_or(rom::INVALID)?
                        .clone();
                    let address = Occupant {
                        row: row_index,
                        column,
                        key: row.lease.key().clone(),
                    };
                    result
                        .entry(window.identity.key(mode))
                        .or_default()
                        .push(EditPin {
                            lease: row.lease.clone(),
                            address,
                            editor,
                            seat,
                            value,
                        });
                }
            }
        }
        Ok(())
    }
}

pub(super) fn admit_window<'a>(
    admission: &mut VirtualAdmission<'a>,
    adapter: &'a str,
    snapshot: &VirtualAdapterSnapshot,
    budget: WindowBudget,
    mut pins: SmallVec<[EditPin; 1]>,
) -> Result<AdmittedItems, BundleError> {
    let mut admit = |budget| {
        admission
            .admit(adapter, snapshot, budget)
            .map_err(BundleError::VirtualAdapter)
    };
    let mut admitted = admit(budget)?;
    let (mut occupants, exceeds_capacity) = select_occupants(&admitted, budget, &pins)?;
    if exceeds_capacity && budget.overscan != 0 {
        admitted = admit(WindowBudget {
            overscan: 0,
            ..budget
        })?;
        (occupants, _) = select_occupants(&admitted, budget, &pins)?;
    }
    pins.retain(|pin| !pin.is_admitted(&admitted));
    let grid_placements = snapshot
        .as_window()
        .map(|snapshot| snapshot.grid_placement(&admitted, budget))
        .transpose()
        .map_err(BundleError::VirtualAdapter)?
        .flatten()
        .map(|grid| {
            let columns = admitted.columns.as_ref().map_or(0, Vec::len);
            occupants
                .iter()
                .map(|occupant| {
                    let cell = admitted
                        .ordinal(occupant.row, occupant.column)
                        .filter(|_| columns != 0)
                        .map(|ordinal| grid.cell(ordinal / columns, ordinal % columns));
                    Placement {
                        origin: cell.map_or([0.0; 2], |cell| [cell.rect.x, cell.rect.y]),
                        size: cell.map_or([None; 2], |cell| {
                            [cell.rect.width, cell.rect.height].map(|size| Some(Length::Px(size)))
                        }),
                        rtl: false,
                        bands: 0,
                        clip: Some(
                            cell.and_then(|cell| cell.clip)
                                .map_or_else(ClipPath::empty, rect_clip),
                        ),
                    }
                })
                .collect()
        });
    Ok(AdmittedItems {
        admitted,
        occupants,
        pins,
        grid_placements,
    })
}

pub(super) struct AdmittedItems {
    pub(super) admitted: std::sync::Arc<AdmittedWindow>,
    pub(super) occupants: Vec<Occupant>,
    pub(super) pins: SmallVec<[EditPin; 1]>,
    pub(super) grid_placements: Option<Vec<Placement>>,
}

fn select_occupants(
    admitted: &AdmittedWindow,
    budget: WindowBudget,
    pins: &[EditPin],
) -> Result<(Vec<Occupant>, bool), BundleError> {
    let mut occupants = (0..admitted.item_count())
        .map(|index| Occupant::at(admitted, index).ok_or(rom::INVALID))
        .collect::<Result<Vec<_>, _>>()?;
    let mut added_rows = SmallVec::<[usize; 2]>::new();
    let mut added_columns = SmallVec::<[usize; 2]>::new();
    for pin in pins {
        if occupants
            .iter()
            .any(|occupant| occupant.key == *pin.lease.key())
        {
            continue;
        }
        let new_row = !added_rows.contains(&pin.address.row)
            && admitted
                .rows
                .binary_search_by_key(&pin.address.row, |(row, _)| *row)
                .is_err();
        let new_column = admitted
            .columns
            .as_ref()
            .zip(pin.address.column)
            .filter(|(columns, column)| {
                !added_columns.contains(column)
                    && columns
                        .binary_search_by_key(column, |(column, _)| *column)
                        .is_err()
            })
            .map(|(_, column)| column);
        if new_row {
            added_rows.push(pin.address.row);
        }
        added_columns.extend(new_column);
        occupants.push(pin.address.clone());
    }
    occupants.sort_by_key(|occupant| (occupant.row, occupant.column));
    // Give up overscan under pressure, then retain any remaining edit owners in
    // slots reserved independently of the provider's row/column/cell capacity.
    let exceeds_capacity = occupants.len() > budget.cells
        || admitted.rows.len() + added_rows.len() > budget.rows
        || admitted.columns.as_ref().map_or(0, Vec::len) + added_columns.len()
            > budget.columns.unwrap_or(0);
    Ok((occupants, exceeds_capacity))
}

pub(super) fn occupant_value<'a>(
    snapshot: &'a VirtualAdapterSnapshot,
    pins: &'a [EditPin],
    occupant: &Occupant,
) -> Result<&'a UiValue, BundleError> {
    snapshot
        .payload(occupant.row, occupant.column)
        .or_else(|| {
            pins.iter()
                .find(|pin| pin.address == *occupant)
                .map(|pin| &pin.value)
        })
        .ok_or(BundleError::VirtualAdapter(
            VirtualAdapterError::MissingItem,
        ))
}

fn public_key(key: &ValueKey) -> Result<u64, BundleError> {
    // ROM uses the engine's u64 RowKey domain. Reconciliation compares the original keys.
    let hash = |tag, bytes: &[u8]| {
        let mut hasher = Blake3Hasher::new();
        hasher.update(&[tag]);
        hasher.update(bytes);
        let [a, b, c, d, e, f, g, h, ..] = hasher.finalize();
        u64::from_le_bytes([a, b, c, d, e, f, g, h])
    };
    match key {
        ValueKey::U64(value) => Ok(*value),
        ValueKey::I64(value) => Ok(hash(0, &value.to_le_bytes())),
        ValueKey::Str(value) => Ok(hash(1, value.as_bytes())),
        _ => Err(rom::INVALID.into()),
    }
}

#[derive(Clone, PartialEq)]
struct Constraints {
    cross: f32,
    scale: [f32; 4],
    estimate: [Option<f32>; 2],
    locale: Option<u64>,
    catalog: super::dirty::LocaleKey,
    direction: Direction,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RevealWindowId {
    site: u64,
    structure_generation: u64,
}

#[derive(Default)]
pub(super) struct WindowGeometry {
    reveal_id: Option<RevealWindowId>,
    revision: Option<VirtualRevision>,
    constraints: Option<Constraints>,
    admitted_estimate: Option<[Option<f32>; 2]>,
    measured: BTreeMap<usize, MeasuredRow>,
    adjustments: Vec<(usize, f64)>,
    provider_measurements: bool,
    scroll_extent: [f32; 2],
    sample: Option<Sample>,
    anchor: Option<PendingAnchor>,
    reading: [Option<SavedReading>; 2],
    reading_scroll: Option<[f64; 2]>,
    measurement_scratch: Vec<(usize, MeasuredRow)>,
}

#[derive(Clone)]
struct MeasuredRow {
    key: ValueKey,
    size: f32,
}

#[derive(Clone, Copy, PartialEq)]
struct Sample {
    axes: [Option<VirtualAxis>; 2],
    size: [f32; 2],
    scroll: [f64; 2],
    origin: [f64; 2],
    layout: u64,
}

impl Sample {
    fn rebase(self) -> [f64; 2] {
        std::array::from_fn(|axis| {
            let scroll = self.scroll[axis];
            if self.axes[axis].is_some() && scroll.abs() >= REBASE_THRESHOLD {
                (scroll / SCENE_ORIGIN_SPAN).floor() * SCENE_ORIGIN_SPAN
            } else {
                0.0
            }
        })
    }
}

#[derive(Default)]
pub(super) struct ScrollGeometry {
    extent: [f32; 2],
    origin: [f64; 2],
}

struct PendingAnchor {
    scroll: [f64; 2],
    target: [f64; 2],
    layout: u64,
}

#[derive(Clone, PartialEq)]
#[cfg_attr(all(test, feature = "source"), derive(Default))]
pub(super) struct Placement {
    origin: [f32; 2],
    size: [Option<Length>; 2],
    rtl: bool,
    bands: i32,
    clip: Option<ClipPath>,
}

impl Placement {
    pub(super) fn apply(&self, style: &mut NodeStyle) {
        style.position = Position::Absolute;
        style.margin = EdgeInsets::ZERO;
        style.inset = EdgeInsets {
            left: (!self.rtl).then_some(Length::Px(self.origin[0])),
            right: self.rtl.then_some(Length::Px(self.origin[0])),
            top: Length::Px(self.origin[1]),
            ..EdgeInsets::default()
        };
        for (size, (slot, preferred, min, max)) in self.size.into_iter().zip([
            (
                &mut style.w,
                &mut style.width,
                &mut style.min_width,
                &mut style.max_width,
            ),
            (
                &mut style.h,
                &mut style.height,
                &mut style.min_height,
                &mut style.max_height,
            ),
        ]) {
            if let Some(size) = size {
                *slot = Some(AxisSizing::Length(size));
                *preferred = size;
                *min = size;
                *max = size;
            }
        }
        style.z_index = self.bands;
        style.clip_path.clone_from(&self.clip);
    }
}

fn rect_clip(rect: Rect) -> ClipPath {
    let right = rect.x + rect.width;
    let bottom = rect.y + rect.height;
    ClipPath::polygon(&[
        [Length::Px(rect.x), Length::Px(rect.y)],
        [Length::Px(right), Length::Px(rect.y)],
        [Length::Px(right), Length::Px(bottom)],
        [Length::Px(rect.x), Length::Px(bottom)],
    ])
    .unwrap_or_else(ClipPath::empty)
}

fn axis_count(snapshot: &VirtualAdapterSnapshot, axis: VirtualAxis) -> usize {
    match axis {
        VirtualAxis::Row => snapshot.row_count(),
        VirtualAxis::Column => snapshot
            .as_window()
            .and_then(|window| window.axis(axis))
            .map_or(0, |axis| axis.count),
    }
}

fn invalid_extent_error() -> BundleError {
    super::mount_error(
        "E205",
        "virtual extent requires a positive non-percent length",
    )
}

fn resolve_extent(
    mount: &MountedBundle,
    store: &DataStore,
    tree: &mut UiTree,
    extent: Option<super::build::VirtualExtent>,
    environment: Option<crate::SurfaceEnvironment>,
    size: [f32; 2],
) -> Result<Option<f32>, BundleError> {
    let Some(extent) = extent else {
        return Ok(None);
    };
    let has_known_viewport = environment.is_some() || size != [0.0; 2];
    let density = environment.map_or(1.0, crate::SurfaceEnvironment::effective_hud_scale);
    let known_viewport = environment
        .map(|env| env.viewport)
        .or_else(|| (size != [0.0; 2]).then(|| fret_core::layout::ViewportMetrics::new(size)));
    let root_font_size = Some(environment.map_or_else(
        || fret_core::layout::ViewportMetrics::new([0.0; 2]).root_font_size,
        |env| env.viewport.root_font_size,
    ));
    let length = match extent {
        super::build::VirtualExtent::Static(length) => length,
        super::build::VirtualExtent::Dynamic {
            dag,
            instance,
            theme_parent,
            cached,
        } => {
            if let Some(viewport) = known_viewport {
                let input =
                    style::Inputs::app(mount, store, Some(instance), theme_parent, Some(tree))
                        .with_default_root_font_size()
                        .with_viewport(viewport);
                vm::evaluate_with(&mount.bundle, dag, &input, tree, |value, _| {
                    value.value().as_length()
                })
                .ok()
                .flatten()
                .ok_or_else(|| {
                    super::mount_error("E205", "active virtual extent could not be evaluated")
                })?
            } else if let Some(length) = cached {
                length
            } else {
                // Use the adapter estimate until the first layout supplies a viewport.
                return Ok(None);
            }
        }
    };
    if length.has_percent() {
        return Err(invalid_extent_error());
    }
    if !has_known_viewport && length.terms().any(|(unit, _)| unit.viewport()) {
        // Use the adapter estimate until the first layout supplies a viewport.
        return Ok(None);
    }
    let extent = length
        .pixels_with(known_viewport, root_font_size, density)
        .map_err(|_| invalid_extent_error())? as f32;
    if !extent.is_finite() || extent <= 0.0 {
        return Err(invalid_extent_error());
    }
    Ok(Some(extent))
}

fn resolve_extents(
    mount: &MountedBundle,
    store: &DataStore,
    tree: &mut UiTree,
    extents: [Option<super::build::VirtualExtent>; 2],
    environment: Option<crate::SurfaceEnvironment>,
    size: [f32; 2],
) -> Result<[Option<f32>; 2], BundleError> {
    let row = resolve_extent(mount, store, tree, extents[0], environment, size)?;
    let column = resolve_extent(mount, store, tree, extents[1], environment, size)?;
    Ok([row, column])
}

fn viewport_size(tree: &UiTree, parent: NodeId) -> [f32; 2] {
    tree.scroll_viewport_rect(parent)
        .or_else(|| tree.local_bounds(parent))
        .map_or([0.0; 2], |rect| [rect.width, rect.height])
}

impl WindowGeometry {
    fn estimate(&self, axis: VirtualAxis) -> Option<f32> {
        self.constraints.as_ref()?.estimate[usize::from(axis == VirtualAxis::Column)]
    }

    fn offset(
        &self,
        snapshot: &VirtualAdapterSnapshot,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<f64, BundleError> {
        let mut start = snapshot
            .axis_offset(axis, index, self.provider_measurements, self.estimate(axis))
            .ok_or_else(geometry_error)?;
        if axis == VirtualAxis::Row {
            let count = self.adjustments.partition_point(|&(row, _)| row < index);
            if count != 0 {
                start += self.adjustments[count - 1].1;
            }
        }
        if (start as f32).is_finite() && start >= 0.0 {
            Ok(start)
        } else {
            Err(geometry_error())
        }
    }

    fn provider_size(
        &self,
        snapshot: &VirtualAdapterSnapshot,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<f32, BundleError> {
        snapshot
            .axis_size(axis, index, self.provider_measurements, self.estimate(axis))
            .ok_or_else(geometry_error)
    }

    fn rebuild_adjustments(
        &mut self,
        snapshot: &VirtualAdapterSnapshot,
    ) -> Result<(), BundleError> {
        let mut sum = 0.0;
        let mut adjustments = std::mem::take(&mut self.adjustments);
        adjustments.clear();
        for (&row, measured) in &self.measured {
            sum += f64::from(measured.size)
                - f64::from(self.provider_size(snapshot, VirtualAxis::Row, row)?);
            adjustments.push((row, sum));
        }
        self.adjustments = adjustments;
        Ok(())
    }

    fn trim_measurements(
        &mut self,
        snapshot: &VirtualAdapterSnapshot,
        retained: &[VirtualRow],
        capacity: usize,
        center: f64,
    ) -> Result<(), BundleError> {
        let visible = snapshot.visible();
        let evictable = |&row: &usize| {
            !visible.contains(&row)
                && retained
                    .binary_search_by_key(&row, |entry| entry.occupant.row)
                    .is_err()
        };
        let excess = self.measured.len().saturating_sub(capacity);
        if excess != 0 {
            let candidates = self.measured.keys().copied().filter(evictable);
            let mut front = candidates.clone().peekable();
            let mut back = candidates.rev().peekable();
            let distance = |row| -> Result<f64, BundleError> {
                let start = self.offset(snapshot, VirtualAxis::Row, row)?;
                let size = f64::from(self.size(snapshot, VirtualAxis::Row, row)?);
                Ok((start + size * 0.5 - center).abs())
            };
            let mut left = None;
            let mut right = None;
            // Compare the two tails using the same prefix sums throughout this
            // eviction pass. The extremes suffice because row centers are ordered.
            for _ in 0..excess {
                let (Some(&first), Some(&last)) = (front.peek(), back.peek()) else {
                    break;
                };
                if first > last {
                    break;
                }
                if distance(first)? >= distance(last)? {
                    left = front.next();
                } else {
                    right = back.next();
                }
            }
            self.measured.retain(|&row, _| {
                !evictable(&row)
                    || (left.is_none_or(|left| row > left) && right.is_none_or(|right| row < right))
            });
            self.rebuild_adjustments(snapshot)?;
        }
        Ok(())
    }

    fn size(
        &self,
        snapshot: &VirtualAdapterSnapshot,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<f32, BundleError> {
        if axis == VirtualAxis::Row
            && let Some(measured) = self.measured.get(&index)
        {
            return Ok(measured.size);
        }
        self.provider_size(snapshot, axis, index)
    }

    fn intrinsic(&self, snapshot: &VirtualAdapterSnapshot, row: usize) -> bool {
        snapshot
            .as_window()
            .and_then(|window| window.axis(VirtualAxis::Row))
            .is_some_and(|axis| {
                matches!(&axis.sizes, VirtualAxisSize::Estimated { measured, .. }
                if !self.provider_measurements || !measured.contains_key(&row))
            })
    }

    pub(super) fn restore_from(
        &mut self,
        prior: &VirtualWindow,
        old: &VirtualAdapterSnapshot,
        next: WindowTracks<'_>,
        view: ReadingView<f32, WindowScroll>,
    ) -> Result<(), BundleError> {
        let geometry = &prior.geometry;
        if old.generation() != next.snapshot.generation() {
            return Ok(());
        }
        // Restoration follows the reconciliation mode's window correspondence.
        // An outstanding reveal keeps that window even when its ROM site moves.
        self.reveal_id = geometry.reveal_id;
        if geometry.sample.is_none() && geometry.anchor.is_none() {
            return Ok(());
        }
        self.constraints.clone_from(&geometry.constraints);
        let revision = super::adapter_revision(next.snapshot);
        self.revision = Some(revision);
        if super::adapter_revision(old) == revision {
            self.provider_measurements = geometry.provider_measurements;
            self.measured.clone_from(&geometry.measured);
            self.adjustments.clone_from(&geometry.adjustments);
        } else {
            self.provider_measurements = true;
            if let Some(window) = next.snapshot.as_window() {
                for measured in geometry.measured.values() {
                    let row = window
                        .index_of(VirtualAxis::Row, &measured.key)
                        .map_err(BundleError::VirtualAdapter)?;
                    if let Some(row) = row.filter(|&row| self.intrinsic(next.snapshot, row)) {
                        self.measured.insert(row, measured.clone());
                    }
                }
                self.rebuild_adjustments(next.snapshot)?;
            }
        }
        let view = ReadingView {
            scroll: view
                .axes
                .offset
                .unwrap_or_else(|| view.scroll.map(f64::from)),
            axes: view.axes.mapping,
            layout: view.layout,
        };
        let fallback;
        let reading = if geometry.reading_scroll == Some(view.scroll) {
            &geometry.reading
        } else {
            // Input can scroll between the last flush and adapter publication. In that
            // case use keys admitted under the previous revision, even if its oracle advanced.
            fallback = geometry.sample_reading(prior.tracks(old), view, false)?;
            &fallback
        };
        self.anchor = self.resolve_reading(next, view, reading)?;
        Ok(())
    }

    fn inline_sign(&self) -> f64 {
        if self
            .constraints
            .as_ref()
            .is_some_and(|constraints| constraints.direction.is_rtl())
        {
            -1.0
        } else {
            1.0
        }
    }

    fn sample_reading(
        &self,
        tracks: WindowTracks<'_>,
        view: ReadingView,
        lookup_unrealized: bool,
    ) -> Result<[Option<SavedReading>; 2], BundleError> {
        let scroll = self
            .anchor
            .as_ref()
            .filter(|anchor| anchor.scroll == view.scroll)
            .map_or(view.scroll, |anchor| anchor.target);
        let mut reading = [None, None];
        let signs = [self.inline_sign(), 1.0];
        for (component, axis) in view.axes.into_iter().enumerate() {
            let Some(axis) = axis else { continue };
            let scroll = scroll[component] * signs[component];
            if scroll <= 0.0 {
                continue;
            }
            let past_band = scroll + tracks.band_extent(self, axis)?;
            let count = axis_count(tracks.snapshot, axis);
            let mut first = 0;
            let mut end = count;
            while first < end {
                let mid = first + (end - first) / 2;
                if self.offset(tracks.snapshot, axis, mid + 1)? <= past_band {
                    first = mid + 1;
                } else {
                    end = mid;
                }
            }
            while first < count && tracks.is_in_band(axis, first) {
                first += 1;
            }
            if first == count {
                continue;
            }
            let after = (first + 1..count).find(|&index| !tracks.is_in_band(axis, index));
            let before = (0..first)
                .rev()
                .find(|&index| !tracks.is_in_band(axis, index));
            let mut keys = [None, None, None];
            for (slot, index) in [Some(first), after, before].into_iter().enumerate() {
                let Some(index) = index else { continue };
                keys[slot] = tracks.key(axis, index, lookup_unrealized)?;
            }
            if keys[0].is_none() {
                continue;
            }
            reading[component] = Some(SavedReading {
                keys,
                within: (past_band - self.offset(tracks.snapshot, axis, first)?).max(0.0),
            });
        }
        Ok(reading)
    }

    fn resolve_reading(
        &self,
        tracks: WindowTracks<'_>,
        view: ReadingView,
        reading: &[Option<SavedReading>; 2],
    ) -> Result<Option<PendingAnchor>, BundleError> {
        let mut target = view.scroll;
        let signs = [self.inline_sign(), 1.0];
        for (component, axis) in view.axes.into_iter().enumerate() {
            let Some((axis, reading)) = axis.zip(reading[component].as_ref()) else {
                continue;
            };
            for (slot, key) in reading.keys.iter().enumerate() {
                let Some(key) = key else { continue };
                let found = if let Some(window) = tracks.snapshot.as_window() {
                    match window.index_of(axis, key) {
                        Ok(found) => found,
                        // The active revision can briefly lag a shared oracle during a host flush.
                        Err(VirtualAdapterError::StaleRevision) => tracks
                            .positions(axis)
                            .iter()
                            .find_map(|(index, candidate)| (candidate == key).then_some(*index)),
                        Err(error) => return Err(BundleError::VirtualAdapter(error)),
                    }
                } else {
                    tracks.snapshot.lookup(key)
                };
                if let Some(index) = found.filter(|&index| !tracks.is_in_band(axis, index)) {
                    let start = self.offset(tracks.snapshot, axis, index)?;
                    let within = if slot == 0 {
                        reading
                            .within
                            .min(f64::from(self.size(tracks.snapshot, axis, index)?))
                    } else {
                        0.0
                    };
                    let band = tracks.band_extent(self, axis)?;
                    target[component] = (start + within - band).max(0.0) * signs[component];
                    break;
                }
            }
        }
        Ok((target != view.scroll).then_some(PendingAnchor {
            scroll: view.scroll,
            target,
            layout: view.layout,
        }))
    }
}

#[derive(Clone, Copy)]
pub(super) struct ReadingView<Coordinate = f64, Axes = [Option<VirtualAxis>; 2]> {
    pub(super) scroll: [Coordinate; 2],
    pub(super) axes: Axes,
    pub(super) layout: u64,
}

struct SavedReading {
    keys: [Option<ValueKey>; 3],
    within: f64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct WindowScroll {
    mapping: [Option<VirtualAxis>; 2],
    offset: Option<[f64; 2]>,
}

#[derive(Clone, Copy)]
pub(super) struct WindowTracks<'a> {
    pub(super) snapshot: &'a VirtualAdapterSnapshot,
    pub(super) admitted: &'a AdmittedWindow,
    pub(super) budget: WindowBudget,
}

impl<'a> WindowTracks<'a> {
    fn positions(self, axis: VirtualAxis) -> &'a [(usize, ValueKey)] {
        match axis {
            VirtualAxis::Row => &self.admitted.rows,
            VirtualAxis::Column => self.admitted.columns.as_deref().unwrap_or_default(),
        }
    }

    fn is_in_band(self, axis: VirtualAxis, index: usize) -> bool {
        let frozen = match axis {
            VirtualAxis::Row => self.budget.frozen_rows,
            VirtualAxis::Column => self.budget.frozen_columns,
        };
        index < frozen
            || self
                .snapshot
                .as_window()
                .and_then(|window| window.axis(axis))
                .is_some_and(|axis| axis.sticky.binary_search(&index).is_ok())
    }

    fn band_extent(self, geometry: &WindowGeometry, axis: VirtualAxis) -> Result<f64, BundleError> {
        self.positions(axis)
            .iter()
            .filter(|(index, _)| self.is_in_band(axis, *index))
            .try_fold(0.0, |band, &(index, _)| {
                Ok(band + f64::from(geometry.size(self.snapshot, axis, index)?))
            })
    }

    fn key(
        self,
        axis: VirtualAxis,
        index: usize,
        lookup_unrealized: bool,
    ) -> Result<Option<ValueKey>, BundleError> {
        let Some(window) = self.snapshot.as_window() else {
            return Ok(self.snapshot.key_at(index).cloned());
        };
        let positions = self.positions(axis);
        if let Ok(slot) = positions.binary_search_by_key(&index, |&(index, _)| index) {
            return Ok(Some(positions[slot].1.clone()));
        }
        if !lookup_unrealized {
            return Ok(None);
        }
        match window.key_at(axis, index) {
            Ok(key) => Ok(key),
            Err(VirtualAdapterError::StaleRevision) => Ok(None),
            Err(error) => Err(BundleError::VirtualAdapter(error)),
        }
    }
}

fn geometry_error() -> BundleError {
    BundleError::VirtualAdapter(VirtualAdapterError::InvalidGeometry)
}

/// A reveal waits for the provider to publish the window at this scroll offset.
#[derive(Clone)]
pub(super) struct RowReveal {
    pub(super) adapter: smol_str::SmolStr,
    pub(super) window: RevealWindowId,
    pub(super) revision: VirtualRevision,
    pub(super) axis: u8,
    pub(super) offset: [f64; 2],
}

impl RowReveal {
    pub(super) fn scroll(mut self, tree: &mut UiTree, viewport: NodeId) -> Self {
        let _ = tree.set_scroll_offset_for_reveal_f64(viewport, self.offset);
        self.offset = tree.scroll_offset_f64(viewport);
        self
    }
}

impl MountedBundle {
    pub(super) fn virtual_row_reveal(
        &mut self,
        tree: &UiTree,
        viewport: NodeId,
        key: &ValueKey,
    ) -> Option<RowReveal> {
        let parent = self.node_index(viewport)?;
        for (adapter, windows) in &mut self.virtual_windows {
            let Some(snapshot) = self.virtual_adapters.get(adapter) else {
                continue;
            };
            for window in windows
                .iter_mut()
                .filter(|window| window.parent == Some(parent))
            {
                let Some(axis) = window
                    .scroll_axes(&self.nodes, tree)
                    .mapping
                    .iter()
                    .position(|axis| *axis == Some(VirtualAxis::Row))
                else {
                    continue;
                };
                if let Some(offset) =
                    window.reveal_offset(&self.nodes, tree, viewport, snapshot, key)
                {
                    let id = window.geometry.reveal_id.get_or_insert(RevealWindowId {
                        site: window.identity.reload,
                        structure_generation: self.structure_generation,
                    });
                    return Some(RowReveal {
                        adapter: adapter.clone(),
                        window: *id,
                        revision: super::adapter_revision(snapshot),
                        axis: axis as u8,
                        offset,
                    });
                }
            }
        }
        None
    }

    pub(super) fn reveal_window(
        &self,
        viewport: NodeId,
        reveal: &RowReveal,
    ) -> Option<(&VirtualWindow, &VirtualAdapterSnapshot)> {
        let parent = self.node_index(viewport)?;
        let window = self
            .virtual_windows
            .get(&reveal.adapter)?
            .iter()
            .find(|window| {
                window.parent == Some(parent) && window.geometry.reveal_id == Some(reveal.window)
            })?;
        let snapshot = self.virtual_adapters.get(&reveal.adapter)?;
        Some((window, snapshot))
    }

    pub(super) fn virtual_reveal_node(
        &self,
        window: &VirtualWindow,
        viewport: NodeId,
        key: &ValueKey,
        tree: &UiTree,
    ) -> Option<NodeId> {
        window
            .rows
            .iter()
            .filter(|row| match &row.occupant.key {
                VirtualItemKey::Row(row) | VirtualItemKey::Cell { row, .. } => row == key,
            })
            .flat_map(|row| self.nodes[row.nodes.clone()].iter())
            .find_map(|retained| {
                let node = retained.node;
                (retained.parent == window.parent
                    && tree.parent(node) == Some(viewport)
                    && tree.is_available(node)
                    && tree.bounds(node).is_some())
                .then_some(node)
            })
    }
}

impl VirtualWindow {
    pub(super) fn reveal_offset(
        &self,
        nodes: &[Retained],
        tree: &UiTree,
        viewport: NodeId,
        snapshot: &VirtualAdapterSnapshot,
        key: &ValueKey,
    ) -> Option<[f64; 2]> {
        let WindowScroll { mapping, offset } = self.scroll_axes(nodes, tree);
        let axis = mapping
            .iter()
            .position(|axis| *axis == Some(VirtualAxis::Row))?;
        let mut offset = offset?;
        let index = if let Some(window) = snapshot.as_window() {
            window.index_of(VirtualAxis::Row, key).ok().flatten()?
        } else {
            snapshot.lookup(key)?
        };
        let tracks = self.tracks(snapshot);
        if tracks.is_in_band(VirtualAxis::Row, index) {
            return Some(offset);
        }
        let start = self
            .geometry
            .offset(snapshot, VirtualAxis::Row, index)
            .ok()?;
        let size = f64::from(self.geometry.size(snapshot, VirtualAxis::Row, index).ok()?);
        let band = tracks.band_extent(&self.geometry, VirtualAxis::Row).ok()?;
        let span = f64::from(viewport_size(tree, viewport)[axis]);
        let sign = if axis == 0 {
            self.geometry.inline_sign()
        } else {
            1.0
        };
        let head = (start - band).max(0.0);
        let tail = (start + size - span).clamp(0.0, head);
        offset[axis] = (offset[axis] * sign).clamp(tail, head) * sign;
        Some(offset)
    }

    fn tracks<'a>(&'a self, snapshot: &'a VirtualAdapterSnapshot) -> WindowTracks<'a> {
        WindowTracks {
            snapshot,
            admitted: &self.admitted,
            budget: self.budget,
        }
    }

    pub(super) fn scroll_axes(&self, nodes: &[Retained], tree: &UiTree) -> WindowScroll {
        let Some(parent) = self.parent.and_then(|index| nodes.get(index)) else {
            return WindowScroll::default();
        };
        let mapping = match tree.scroll_axes(parent.node) {
            [true, true] if self.budget.columns.is_some() => {
                [Some(VirtualAxis::Column), Some(VirtualAxis::Row)]
            }
            [true, false] => [Some(VirtualAxis::Row), None],
            [_, true] => [None, Some(VirtualAxis::Row)],
            _ => [None; 2],
        };
        WindowScroll {
            mapping,
            offset: Some(tree.scroll_offset_f64(parent.node)),
        }
    }

    fn owns_viewport_children(&self, nodes: &[Retained], tree: &UiTree, parent: NodeId) -> bool {
        self.rows
            .iter()
            .flat_map(|row| row.nodes.clone())
            .filter(|&index| tree.parent(nodes[index].node) == Some(parent))
            .count()
            == tree.children(parent).len()
    }
}

impl MountedBundle {
    pub(super) fn admit_virtual_extents(
        &mut self,
        staging: &mut UiTree,
        tree: &UiTree,
        store: &DataStore,
        retained_parent: impl Fn(usize) -> Option<NodeId>,
    ) -> Result<(), BundleError> {
        let mut admitted = smallvec::SmallVec::<[Option<[Option<f32>; 2]>; 4]>::new();
        for window in self.virtual_windows.values().flatten() {
            let estimate = match window.parent {
                Some(parent) => {
                    let size = retained_parent(parent)
                        .map_or([0.0; 2], |parent| viewport_size(tree, parent));
                    Some(resolve_extents(
                        self,
                        store,
                        staging,
                        window.extents,
                        self.environment,
                        size,
                    )?)
                }
                None => None,
            };
            admitted.push(estimate);
        }
        for (window, estimate) in self.virtual_windows.values_mut().flatten().zip(admitted) {
            if let Some(estimate) = estimate {
                // Reuse the admitted estimate on publication, even if the viewport's
                // scroll configuration changes before its next layout.
                window.geometry.admitted_estimate = Some(estimate);
            }
        }
        Ok(())
    }

    pub(super) fn refresh_virtual_geometry(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<bool, BundleError> {
        self.project_virtual_geometry(tree, store, |_| None)
    }

    pub(super) fn prepare_virtual_reload(
        &mut self,
        staging: &mut UiTree,
        tree: &UiTree,
        store: &DataStore,
        retained: impl Fn(usize) -> Option<NodeId>,
    ) -> Result<(), BundleError> {
        self.project_virtual_geometry(staging, store, |index| {
            retained(index).map(|node| (tree, node))
        })?;
        Ok(())
    }

    pub(super) fn rebind_virtual_geometry(&mut self, live: impl Fn(NodeId) -> NodeId) {
        self.tables.virtual_placements = std::mem::take(&mut self.tables.virtual_placements)
            .into_iter()
            .map(|(node, placement)| (live(node), placement))
            .collect();
        self.tables.virtual_scrolls = std::mem::take(&mut self.tables.virtual_scrolls)
            .into_iter()
            .map(|(node, extent)| (live(node), extent))
            .collect();
    }

    fn project_virtual_geometry<'a>(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        retained_viewport: impl Fn(usize) -> Option<(&'a UiTree, NodeId)>,
    ) -> Result<bool, BundleError> {
        let mut released = false;
        for scroll in self.tables.virtual_scrolls.values_mut() {
            *scroll = ScrollGeometry::default();
        }
        let mut resolved_estimates = smallvec::SmallVec::<[Option<[Option<f32>; 2]>; 4]>::new();
        for window in self.virtual_windows.values().flatten() {
            let estimate = if window.geometry.admitted_estimate.is_some() {
                None
            } else if let Some(parent_index) = window.parent {
                let parent = self.nodes[parent_index].node;
                let (viewport, viewport_node) =
                    retained_viewport(parent_index).unwrap_or((&*tree, parent));
                let size = viewport_size(viewport, viewport_node);
                Some(resolve_extents(
                    self,
                    store,
                    tree,
                    window.extents,
                    self.environment,
                    size,
                )?)
            } else {
                None
            };
            resolved_estimates.push(estimate);
        }
        let mut resolved_estimates = resolved_estimates.into_iter();
        for (adapter, windows) in &mut self.virtual_windows {
            let snapshot = self.virtual_adapters.get(adapter).ok_or(rom::INVALID)?;
            for window in windows {
                let resolved_estimate = resolved_estimates.next().flatten();
                let WindowScroll {
                    mapping: axes,
                    offset,
                } = window.scroll_axes(&self.nodes, tree);
                let Some(parent_index) = window.parent else {
                    continue;
                };
                let parent = self.nodes[parent_index].node;
                let retained = retained_viewport(parent_index);
                let (viewport, viewport_node) = retained.unwrap_or((&*tree, parent));
                let scroll = if retained.is_some() {
                    viewport.scroll_offset_f64(viewport_node)
                } else {
                    offset.unwrap_or_default()
                };
                let size = viewport_size(viewport, viewport_node);
                let mut sample = Sample {
                    axes,
                    size,
                    scroll,
                    origin: [0.0; 2],
                    layout: viewport.surface_geometry_revision(viewport_node),
                };
                let tracks = WindowTracks {
                    snapshot,
                    admitted: &window.admitted,
                    budget: window.budget,
                };
                let mut view = ReadingView {
                    scroll,
                    axes,
                    layout: sample.layout,
                };
                let geometry = &mut window.geometry;
                let environment = self.environment;
                let cross = if axes[0] == Some(VirtualAxis::Row) {
                    size[1]
                } else {
                    size[0]
                };
                let locale = tree
                    .root_locale()
                    .map(|locale| blake3_64(locale.as_bytes()));
                let estimate = match geometry.admitted_estimate.take() {
                    Some(estimate) => estimate,
                    None => resolved_estimate.unwrap_or([None; 2]),
                };
                let constraints = Constraints {
                    cross,
                    scale: environment.map_or([1.0, 1.0, 1.0, 16.0], |env| {
                        [
                            env.scale, // Text shaping quantizes row heights in physical pixels.
                            env.effective_hud_scale(),
                            env.font_scale,
                            env.viewport.root_font_size,
                        ]
                    }),
                    estimate,
                    locale,
                    catalog: super::dirty::LocaleKey::sample(store),
                    direction: style::layout_direction(tree, parent),
                };
                let revision = super::adapter_revision(snapshot);
                if geometry.revision != Some(revision) {
                    if let Some(reveal) = self.tables.scroll_reveals.get_mut(&parent) {
                        reveal.adapter_changed();
                    }
                    geometry.revision = Some(revision);
                    geometry.provider_measurements = true;
                    geometry.measured.clear();
                    geometry.adjustments.clear();
                }
                let constraints_changed = geometry.constraints.as_ref() != Some(&constraints);
                if constraints_changed
                    && geometry
                        .constraints
                        .as_ref()
                        .is_some_and(|constraints| constraints.cross > 0.0)
                {
                    let next = WindowGeometry {
                        constraints: Some(constraints.clone()),
                        provider_measurements: false,
                        ..Default::default()
                    };
                    let reading = geometry.sample_reading(tracks, view, true)?;
                    geometry.anchor = next.resolve_reading(tracks, view, &reading)?;
                    geometry.provider_measurements = false;
                    geometry.measured.clear();
                    geometry.adjustments.clear();
                }
                geometry.constraints = Some(constraints);
                // A retained viewport applies scroll compensation after the next
                // live layout. Sampling its geometry here leaves its scroll state intact.
                if self
                    .tables
                    .scroll_reveals
                    .get(&parent)
                    .is_some_and(|reveal| reveal.owns_scroll(viewport))
                {
                    geometry.anchor = None;
                }
                if retained.is_none()
                    && let Some(pending) = &geometry.anchor
                    && pending.layout != sample.layout
                {
                    let limits = tree.scroll_limit(parent).map(f64::from);
                    let clamped = std::array::from_fn(|i| {
                        pending.scroll[i].clamp(limits[i].min(0.0), limits[i].max(0.0))
                    });
                    if sample.scroll == clamped {
                        let _ = tree.compensate_prepend_f64(
                            parent,
                            std::array::from_fn(|i| pending.target[i] - clamped[i]),
                        );
                        sample.scroll = tree.scroll_offset_f64(parent);
                        view.scroll = sample.scroll;
                    }
                    geometry.anchor = None;
                }
                let origin = sample.rebase();
                if origin != [0.0; 2] && window.owns_viewport_children(&self.nodes, tree, parent) {
                    sample.origin = origin;
                }
                let geometry = &mut window.geometry;
                if constraints_changed || geometry.sample != Some(sample) {
                    if let Some(component) =
                        axes.iter().position(|axis| *axis == Some(VirtualAxis::Row))
                    {
                        let mut measured = std::mem::take(&mut geometry.measurement_scratch);
                        measured.clear();
                        let layout_changed = geometry
                            .sample
                            .is_some_and(|prior| prior.layout != sample.layout);
                        let rows = if layout_changed {
                            &window.rows[..]
                        } else {
                            &[]
                        };
                        for row in rows {
                            if row.public_geometry && geometry.intrinsic(snapshot, row.occupant.row)
                            {
                                let size = self.nodes[row.nodes.clone()]
                                    .iter()
                                    .filter(|node| node.parent == window.parent && !node.secret)
                                    .filter_map(|node| tree.local_bounds(node.node))
                                    .map(|bounds| [bounds.width, bounds.height][component])
                                    .filter(|size| size.is_finite() && *size > 0.0)
                                    .fold(0.0, f32::max);
                                if size > 0.0 {
                                    if let Some((_, prior)) = measured
                                        .last_mut()
                                        .filter(|(index, _)| *index == row.occupant.row)
                                    {
                                        prior.size = prior.size.max(size);
                                    } else {
                                        let key = match &row.occupant.key {
                                            VirtualItemKey::Row(key)
                                            | VirtualItemKey::Cell { row: key, .. } => key,
                                        };
                                        measured.push((
                                            row.occupant.row,
                                            MeasuredRow {
                                                key: key.clone(),
                                                size,
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                        let changed = measured.iter().any(|(row, new)| {
                            geometry
                                .measured
                                .get(row)
                                .is_none_or(|old| old.size != new.size)
                        });
                        let capacity = window
                            .budget
                            .rows
                            .saturating_mul(MEASURED_WINDOWS)
                            .max(window.budget.rows.saturating_add(window.edit_pins.len()));
                        if changed || geometry.measured.len() > capacity {
                            let reading = if geometry.anchor.is_none() {
                                Some(geometry.sample_reading(tracks, view, true)?)
                            } else {
                                None
                            };
                            if changed {
                                geometry.measured.extend(measured.drain(..));
                                geometry.rebuild_adjustments(snapshot)?;
                            }
                            let sign = if component == 0 {
                                geometry.inline_sign()
                            } else {
                                1.0
                            };
                            let center =
                                sample.scroll[component] * sign + f64::from(size[component]) * 0.5;
                            geometry.trim_measurements(snapshot, &window.rows, capacity, center)?;
                            if let Some(reading) = reading {
                                geometry.anchor =
                                    geometry.resolve_reading(tracks, view, &reading)?;
                            }
                        }
                        geometry.measurement_scratch = measured;
                    }
                    geometry.reading = geometry.sample_reading(tracks, view, true)?;
                    geometry.reading_scroll = Some(view.scroll);
                    if axes != [None; 2]
                        && let Entry::Vacant(entry) = self.tables.virtual_scrolls.entry(parent)
                    {
                        tree.node_mut(parent)
                            .map_err(tree_error)?
                            .edit_style(|style| style.overflow_anchor = OverflowAnchor::None)
                            .map_err(tree_error)?;
                        entry.insert(ScrollGeometry::default());
                    }
                    window.geometry.scroll_extent = WindowProjection {
                        snapshot,
                        nodes: &self.nodes,
                        placements: &mut self.tables.virtual_placements,
                        sample,
                        tree,
                    }
                    .project(window, |index| {
                        released = true;
                        if let Some(dirty) = &mut self.invalidation {
                            dirty.mark_node(index);
                        }
                    })?;
                    window.geometry.sample = Some(sample);
                }
                if let Some(scroll) = self.tables.virtual_scrolls.get_mut(&parent) {
                    if sample.origin != [0.0; 2] {
                        scroll.origin = sample.origin;
                    }
                    for (total, size) in scroll.extent.iter_mut().zip(window.geometry.scroll_extent)
                    {
                        *total = total.max(size);
                    }
                }
            }
        }
        self.publish_virtual_extents(tree)?;
        Ok(released)
    }

    pub(super) fn publish_virtual_extents(&self, tree: &mut UiTree) -> Result<(), BundleError> {
        for (&parent, scroll) in &self.tables.virtual_scrolls {
            tree.set_scroll_scene_origin(parent, scroll.origin);
            tree.node_mut(parent)
                .map_err(tree_error)?
                .set_scroll_content_extent(scroll.extent)
                .map_err(tree_error)?;
        }
        Ok(())
    }
}

struct WindowProjection<'a> {
    snapshot: &'a VirtualAdapterSnapshot,
    nodes: &'a [Retained],
    placements: &'a mut FxHashMap<NodeId, Placement>,
    sample: Sample,
    tree: &'a mut UiTree,
}

impl WindowProjection<'_> {
    fn project(
        self,
        window: &mut VirtualWindow,
        mut release_size: impl FnMut(usize),
    ) -> Result<[f32; 2], BundleError> {
        let Self {
            snapshot,
            nodes,
            placements,
            sample,
            tree,
        } = self;
        let axes = sample.axes;
        let scrolls = axes != [None; 2];
        let positioned = window.grid_placements.as_deref().filter(|_| !scrolls);
        if !scrolls && positioned.is_none() {
            if !placements.is_empty() {
                for index in window.rows.iter().flat_map(|row| row.nodes.clone()) {
                    if nodes[index].parent == window.parent
                        && placements.remove(&nodes[index].node).is_some()
                    {
                        release_size(index);
                    }
                }
            }
            return Ok([0.0; 2]);
        }
        let mut bands = [0.0f64; 2];
        let geometry = &mut window.geometry;
        let tracks = WindowTracks {
            snapshot,
            admitted: &window.admitted,
            budget: window.budget,
        };
        let sign = geometry.inline_sign();
        let rtl = axes[0].is_some() && sign < 0.0;
        let scroll = [sample.scroll[0] * sign, sample.scroll[1]];
        let [origin_x, origin_y] = sample.origin;
        let origin = [origin_x * sign, origin_y];
        let mut sticky = [SmallVec::<[(usize, f64); 8]>::new(), SmallVec::new()];
        for (component, axis) in axes
            .into_iter()
            .enumerate()
            .filter_map(|(component, axis)| Some((component, axis?)))
        {
            for &(index, _) in tracks.positions(axis) {
                if tracks.is_in_band(axis, index) {
                    sticky[component].push((index, bands[component] + scroll[component]));
                    bands[component] += f64::from(geometry.size(snapshot, axis, index)?);
                }
            }
        }
        for (ordinal, row) in window.rows.iter().enumerate() {
            let mut placement = Placement {
                origin: [0.0; 2],
                size: [None; 2],
                rtl,
                bands: 0,
                clip: None,
            };
            if let Some(placements) = positioned {
                placement.clone_from(&placements[ordinal]);
            } else {
                let mut clip = [[0.0; 2]; 2];
                let mut clipped = false;
                for (component, axis) in axes.into_iter().enumerate() {
                    let Some(axis) = axis else {
                        placement.size[component] = Some(Length::Percent(100.0));
                        clip[component][1] = sample.size[component];
                        continue;
                    };
                    let index = match axis {
                        VirtualAxis::Row => row.occupant.row,
                        VirtualAxis::Column => row.occupant.column.ok_or(rom::INVALID)?,
                    };
                    let start = geometry.offset(snapshot, axis, index)?;
                    let size = geometry.size(snapshot, axis, index)?;
                    let band = sticky[component]
                        .binary_search_by_key(&index, |&(index, _)| index)
                        .ok()
                        .map(|slot| sticky[component][slot].1);
                    // A frozen band keeps its start edge in viewport coordinates.
                    placement.origin[component] =
                        (band.unwrap_or(start) - origin[component]) as f32;
                    placement.bands += i32::from(band.is_some());
                    if !(axis == VirtualAxis::Row
                        && row.public_geometry
                        && geometry.intrinsic(snapshot, index))
                    {
                        placement.size[component] = Some(Length::Px(size));
                    }
                    let leading =
                        if band.is_none() && bands[component] > 0.0 && sample.size[component] > 0.0
                        {
                            (scroll[component] + bands[component] - start)
                                .clamp(0.0, f64::from(size)) as f32
                        } else {
                            0.0
                        };
                    clipped |= leading > 0.0;
                    clip[component] = if component == 0 && rtl {
                        [0.0, size - leading]
                    } else {
                        [leading, size]
                    };
                }
                if clipped {
                    let [[left, right], [top, bottom]] = clip;
                    placement.clip = Some(if left < right && top < bottom {
                        rect_clip(Rect::new(left, top, right - left, bottom - top))
                    } else {
                        ClipPath::empty()
                    });
                }
            }
            let mut roots = row
                .nodes
                .clone()
                .filter(|&index| nodes[index].parent == window.parent);
            if let Some(index) = roots.next() {
                if roots.next().is_some() {
                    return Err(super::mount_error(
                        "E307",
                        "positioned virtual items require one retained root",
                    ));
                }
                let root = &nodes[index];
                let previous = placements.get(&root.node);
                if !tree.is_exiting_snapshot(root.node) && previous != Some(&placement) {
                    if previous.is_some_and(|prior| {
                        prior
                            .size
                            .into_iter()
                            .zip(placement.size)
                            .any(|(old, new)| old.is_some() && new.is_none())
                    }) {
                        release_size(index);
                    }
                    tree.node_mut(root.node)
                        .map_err(tree_error)?
                        .edit_style(|style| placement.apply(style))
                        .map_err(tree_error)?;
                    placements.insert(root.node, placement);
                }
            }
        }
        let [width, height] = axes.map(|axis| {
            axis.map_or(Ok(0.0), |axis| {
                geometry
                    .offset(snapshot, axis, axis_count(snapshot, axis))
                    .map(|extent| extent as f32)
            })
        });
        Ok([width?, height?])
    }
}
