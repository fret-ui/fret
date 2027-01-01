//! Projects the admitted adapter coordinates onto retained layout nodes.

use std::collections::hash_map::Entry;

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
        AdmittedWindow, DEFAULT_MEASURED_CAPACITY, MeasuredExtentIndex, VirtualAdapterError,
        VirtualAdapterSnapshot, VirtualAdapters, VirtualAdmission, VirtualAxis, VirtualAxisSize,
        VirtualItemKey, VirtualKeyLease, VirtualRegion, VirtualRevision, WindowBudget,
    },
};

use super::{
    BundleError, MountedBundle, Retained,
    build::{VirtualRow, VirtualWindow},
    rom, style, tree_error, vm,
};

// Match the scene-origin convention of fret-base's VirtualAxis without making
// the binary mount depend on the controller layer.
const REBASE_THRESHOLD: f64 = 131_072.0;
const SCENE_ORIGIN_SPAN: f64 = 4096.0;
const FIRST_MEASURED_EPSILON: f32 = 1e-4;
const MEASURED_EPSILON: f32 = 0.25;
const MAX_VIRTUAL_FEEDBACK_PASSES: u8 = 2;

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
        let col_idx = index(column_index)?;
        let col_key = UiValue::U64(public_key(column)?);
        let row_idx = index(self.row)?;
        let row_key = UiValue::U64(public_key(row)?);
        let region_name: UiValue = region.name().into();
        let fields = fret_loader::schema::VIRTUAL_CELL_FIELDS.map(|(name, _)| match name {
            "col_index" => col_idx.clone(),
            "col_key" => col_key.clone(),
            "region" => region_name.clone(),
            "row_index" => row_idx.clone(),
            "row_key" => row_key.clone(),
            "value" => value.clone(),
            _ => unreachable!("VIRTUAL_CELL_FIELDS covered exhaustively"),
        });
        Ok(UiValue::List(fields.into()))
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
                .any(|owner| owner == (self.seat, self.editor.node()))
                || (tree.focused_for_seat(self.seat) == Some(self.editor.node())
                    && tree
                        .text_edit(self.editor.node())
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
        self.bundle
            .virtual_windows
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
        if let Some(windows) = self.bundle.virtual_windows.get(id) {
            let Some((old, next)) = self
                .host
                .virtual_adapters
                .get(id)
                .zip(adapters.get(id).cloned())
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
                    if ime && tree.focused_for_seat(seat) == Some(editor.node()) {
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

/// Reusable scratch buffers for zero-allocation virtual window admission during scroll slides.
#[derive(Default)]
pub(super) struct AdmitWindowScratch {
    pub(super) admission: crate::patch::AdmissionScratch,
    pub(super) added_rows: SmallVec<[usize; 2]>,
    pub(super) added_columns: SmallVec<[usize; 2]>,
}

pub(super) fn admit_window_into(
    scratch: &mut AdmitWindowScratch,
    snapshot: &VirtualAdapterSnapshot,
    budget: WindowBudget,
    pins: &mut SmallVec<[EditPin; 1]>,
    admitted: &mut std::sync::Arc<AdmittedWindow>,
    occupants: &mut Vec<Occupant>,
    grid_placements: &mut Option<Vec<Placement>>,
) -> Result<(), BundleError> {
    if std::sync::Arc::get_mut(admitted).is_none() {
        *admitted = std::sync::Arc::new(AdmittedWindow::default());
    }
    let admitted_mut = std::sync::Arc::get_mut(admitted).ok_or(rom::INVALID)?;
    snapshot
        .admit_into(budget, &mut scratch.admission, admitted_mut)
        .map_err(BundleError::VirtualAdapter)?;
    let exceeds_capacity = select_occupants_into(
        admitted_mut,
        budget,
        pins,
        &mut scratch.added_rows,
        &mut scratch.added_columns,
        occupants,
    )?;
    if exceeds_capacity && budget.overscan != 0 {
        let tight = WindowBudget {
            overscan: 0,
            ..budget
        };
        snapshot
            .admit_into(tight, &mut scratch.admission, admitted_mut)
            .map_err(BundleError::VirtualAdapter)?;
        let _ = select_occupants_into(
            admitted_mut,
            budget,
            pins,
            &mut scratch.added_rows,
            &mut scratch.added_columns,
            occupants,
        )?;
    }
    pins.retain(|pin| !pin.is_admitted(admitted_mut));
    let maybe_grid = snapshot
        .as_window()
        .map(|snapshot| snapshot.grid_placement(admitted_mut, budget))
        .transpose()
        .map_err(BundleError::VirtualAdapter)?
        .flatten();
    if let Some(grid) = maybe_grid {
        let columns = admitted_mut.columns.as_ref().map_or(0, Vec::len);
        let placements = grid_placements.get_or_insert_with(Vec::new);
        placements.clear();
        for occupant in occupants.iter() {
            let cell = admitted_mut
                .ordinal(occupant.row, occupant.column)
                .filter(|_| columns != 0)
                .map(|ordinal| grid.cell(ordinal / columns, ordinal % columns));
            placements.push(Placement {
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
            });
        }
    } else {
        *grid_placements = None;
    }
    Ok(())
}

fn select_occupants_into(
    admitted: &AdmittedWindow,
    budget: WindowBudget,
    pins: &[EditPin],
    added_rows: &mut SmallVec<[usize; 2]>,
    added_columns: &mut SmallVec<[usize; 2]>,
    occupants: &mut Vec<Occupant>,
) -> Result<bool, BundleError> {
    occupants.clear();
    for index in 0..admitted.item_count() {
        occupants.push(Occupant::at(admitted, index).ok_or(rom::INVALID)?);
    }
    added_rows.clear();
    added_columns.clear();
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
    if !pins.is_empty() {
        occupants.sort_by_key(|occupant| (occupant.row, occupant.column));
    }
    let exceeds_capacity = occupants.len() > budget.cells
        || admitted.rows.len() + added_rows.len() > budget.rows
        || admitted.columns.as_ref().map_or(0, Vec::len) + added_columns.len()
            > budget.columns.unwrap_or(0);
    Ok(exceeds_capacity)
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
    hud_factor: f32,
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
    projected_revision: Option<VirtualRevision>,
    order_revision: Option<u64>,
    constraints: Option<Constraints>,
    admitted_estimate: Option<[Option<f32>; 2]>,
    measured: MeasuredExtentIndex,
    provider_measurements: bool,
    scroll_extent: [f32; 2],
    sample: Option<Sample>,
    anchor: Option<PendingAnchor>,
    reading: [Option<SavedReading>; 2],
    reading_scroll: Option<[f64; 2]>,
    measurement_scratch: Vec<(usize, ValueKey, f32)>,
    feedback_passes_this_frame: u8,
    feedback_frame_generation: u64,
    geometry_version: u64,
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

impl ScrollGeometry {
    fn include(&mut self, geometry: &WindowGeometry) {
        if let Some(sample) = geometry.sample
            && sample.origin != [0.0; 2]
        {
            self.origin = sample.origin;
        }
        for (total, size) in self.extent.iter_mut().zip(geometry.scroll_extent) {
            *total = total.max(size);
        }
    }
}

#[derive(Default)]
pub(super) struct PreparedReading {
    anchor: Option<PendingAnchor>,
    reading: [Option<SavedReading>; 2],
    sampled_at: [f64; 2],
}

#[derive(Clone)]
struct PendingAnchor {
    scroll: [f64; 2],
    target: [f64; 2],
    reading: [Option<SavedReading>; 2],
    layout: u64,
    awaiting_limit: bool,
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
    parent: usize,
    environment: Option<crate::SurfaceEnvironment>,
    size: [f32; 2],
) -> Result<Option<f32>, BundleError> {
    let Some(extent) = extent else {
        return Ok(None);
    };
    let has_known_viewport = environment.is_some() || size != [0.0; 2];
    let density = mount.hud_density(Some(parent), environment);
    let known_viewport = environment
        .map(|env| env.viewport)
        .or_else(|| (size != [0.0; 2]).then(|| fret_core::layout::ViewportMetrics::new(size)));
    let root_font_size = Some(environment.map_or_else(
        || fret_core::layout::ViewportMetrics::new([0.0; 2]).root_font_size(),
        |env| env.viewport.root_font_size(),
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
                vm::evaluate_with(&mount.bundle.program, dag, &input, tree, |value, _| {
                    value.value().as_length()?.linear()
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
    parent: usize,
    environment: Option<crate::SurfaceEnvironment>,
    size: [f32; 2],
) -> Result<[Option<f32>; 2], BundleError> {
    let row = resolve_extent(mount, store, tree, extents[0], parent, environment, size)?;
    let column = resolve_extent(mount, store, tree, extents[1], parent, environment, size)?;
    Ok([row, column])
}

fn viewport_size(tree: &UiTree, parent: NodeId) -> [f32; 2] {
    tree.scroll_viewport_rect(parent)
        .or_else(|| tree.local_bounds(parent))
        .map_or([0.0; 2], |rect| [rect.width, rect.height])
}

impl Constraints {
    fn new(
        tree: &UiTree,
        store: &DataStore,
        parent: NodeId,
        hud_factor: f32,
        environment: Option<crate::SurfaceEnvironment>,
        view: ([Option<VirtualAxis>; 2], [f32; 2]),
        estimate: [Option<f32>; 2],
    ) -> Self {
        let (axes, size) = view;
        let cross = if axes[0] == Some(VirtualAxis::Row) {
            size[1]
        } else {
            size[0]
        };
        let locale = tree
            .root_locale()
            .map(|locale| blake3_64(locale.as_bytes()));
        Constraints {
            cross,
            // A fixed pixel estimate can survive a density change, but
            // measured rows can contain scaled dp and rem descendants.
            hud_factor,
            scale: environment.map_or([1.0, 1.0, 1.0, 16.0], |env| {
                [
                    env.scale, // Text shaping quantizes row heights in physical pixels.
                    env.effective_hud_scale(),
                    env.font_scale,
                    env.viewport.root_font_size(),
                ]
            }),
            estimate,
            locale,
            catalog: super::dirty::LocaleKey::sample(store),
            direction: style::layout_direction(tree, parent),
        }
    }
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
        self.checked_offset(
            snapshot,
            axis,
            index,
            self.provider_measurements,
            self.estimate(axis),
            true,
        )
    }

    fn checked_offset(
        &self,
        snapshot: &VirtualAdapterSnapshot,
        axis: VirtualAxis,
        index: usize,
        provider: bool,
        estimate: Option<f32>,
        measured: bool,
    ) -> Result<f64, BundleError> {
        let mut start = snapshot
            .axis_offset(axis, index, provider, estimate)
            .ok_or_else(geometry_error)?;
        if measured && axis == VirtualAxis::Row {
            start += self.measured.prefix_delta(index);
        }
        if (start as f32).is_finite() && start >= 0.0 {
            Ok(start)
        } else {
            Err(geometry_error())
        }
    }

    pub(super) fn offset_for_inspection(
        &self,
        snapshot: &VirtualAdapterSnapshot,
        axis: VirtualAxis,
        index: usize,
    ) -> Option<f64> {
        self.offset(snapshot, axis, index).ok()
    }

    pub(super) fn size_for_inspection(
        &self,
        snapshot: &VirtualAdapterSnapshot,
        axis: VirtualAxis,
        index: usize,
    ) -> Option<f32> {
        self.size(snapshot, axis, index).ok()
    }

    pub(super) fn geometry_version(&self) -> u64 {
        self.geometry_version
    }

    pub(super) fn is_rtl(&self) -> bool {
        self.inline_sign() < 0.0
    }

    pub(super) fn adopt_scroll_revision(
        &mut self,
        revision: VirtualRevision,
        order_revision: Option<u64>,
    ) {
        self.revision = Some(revision);
        self.order_revision = order_revision;
    }

    // Stage both directions of the key lookup. Publishing a row permutation must
    // never consult the provider after retiring the old occupants and leases.
    pub(super) fn prepare_reading(
        &self,
        prior: &VirtualWindow,
        old: &VirtualAdapterSnapshot,
        next: WindowTracks<'_>,
        view: ReadingView<f32, WindowScroll>,
        reanchor: bool,
    ) -> Result<PreparedReading, BundleError> {
        let view = view.precise();
        let anchor = if reanchor && (self.sample.is_some() || self.anchor.is_some()) {
            self.restored_anchor(prior, old, next, view)?
        } else {
            self.anchor.clone()
        };
        let sampled_at = Self::reading_offset(anchor.as_ref(), view);
        let reading = self.sample_at(next, view.axes, sampled_at, true)?;
        Ok(PreparedReading {
            anchor,
            reading,
            sampled_at,
        })
    }

    pub(super) fn reset_feedback_budget(&mut self) {
        self.feedback_passes_this_frame = 0;
    }

    fn sync_feedback_frame(&mut self, tree: &UiTree) {
        let frame_gen = tree.frame_generation();
        if !tree.is_applying_layout_feedback() && self.feedback_frame_generation != frame_gen {
            self.feedback_frame_generation = frame_gen;
            self.feedback_passes_this_frame = 0;
        }
    }

    fn measurement_changed(
        &self,
        snapshot: &VirtualAdapterSnapshot,
        row: usize,
        measured_size: f32,
    ) -> Result<bool, BundleError> {
        if let Some(existing) = self.measured.get(row) {
            Ok((measured_size - existing.size).abs() > MEASURED_EPSILON)
        } else {
            let base = self.provider_size(snapshot, VirtualAxis::Row, row)?;
            Ok((measured_size - base).abs() > FIRST_MEASURED_EPSILON)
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

    fn trim_measurements(
        &mut self,
        snapshot: &VirtualAdapterSnapshot,
        retained: &[VirtualRow],
        capacity: usize,
        center: f64,
    ) -> Result<usize, BundleError> {
        let provider_measurements = self.provider_measurements;
        let estimate = self.estimate(VirtualAxis::Row);
        self.measured.evict_farthest(
            capacity,
            snapshot.visible(),
            |row| {
                retained
                    .binary_search_by_key(&row, |entry| entry.occupant.row)
                    .is_ok()
            },
            |row| {
                snapshot
                    .axis_offset(VirtualAxis::Row, row, provider_measurements, estimate)
                    .ok_or_else(geometry_error)
            },
            center,
        )
    }

    fn size(
        &self,
        snapshot: &VirtualAdapterSnapshot,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<f32, BundleError> {
        if axis == VirtualAxis::Row
            && let Some(measured) = self.measured.get(index)
        {
            return Ok(measured.size);
        }
        self.provider_size(snapshot, axis, index)
    }

    fn intrinsic(&self, snapshot: &VirtualAdapterSnapshot, row: usize) -> bool {
        row_is_intrinsic(snapshot, self.provider_measurements, row)
    }

    pub(super) fn has_pending_measurement_feedback(
        &self,
        tree: &UiTree,
        parent: NodeId,
        window: &VirtualWindow,
        nodes: &super::Slots<Retained>,
        snapshot: &VirtualAdapterSnapshot,
    ) -> bool {
        let passes = if !tree.is_applying_layout_feedback()
            && self.feedback_frame_generation != tree.frame_generation()
        {
            0
        } else {
            self.feedback_passes_this_frame
        };
        if passes >= MAX_VIRTUAL_FEEDBACK_PASSES {
            return false;
        }
        let layout = tree.surface_geometry_revision(parent);
        if let Some(pending) = &self.anchor
            && (!pending.awaiting_limit || pending.layout != layout)
            && tree.local_bounds(parent).is_some()
        {
            return true;
        }
        let Some(prior) = self.sample else {
            return false;
        };
        if prior.layout == layout {
            return false;
        }
        let size = viewport_size(tree, parent);
        let axes = window.scroll_axes(nodes, tree).mapping;
        if prior.size == [0.0; 2] && size != [0.0; 2] && window.extents.iter().any(Option::is_some)
        {
            return true;
        }
        if let Some(constraints) = &self.constraints {
            let cross = if axes[0] == Some(VirtualAxis::Row) {
                size[1]
            } else {
                size[0]
            };
            if constraints.cross > 0.0 && (constraints.cross - cross).abs() > MEASURED_EPSILON {
                return true;
            }
        }
        let Some(component) = axes.iter().position(|axis| *axis == Some(VirtualAxis::Row)) else {
            return false;
        };
        for row in &window.rows {
            if !row.public_geometry || !self.intrinsic(snapshot, row.occupant.row) {
                continue;
            }
            let measured = nodes
                .range(row.nodes.clone())
                .filter(|node| node.parent == window.parent && !node.secret)
                .filter_map(|node| tree.local_bounds(node.node))
                .map(|bounds| [bounds.width, bounds.height][component])
                .filter(|size| size.is_finite() && *size > 0.0)
                .fold(0.0, f32::max);
            if measured <= 0.0 {
                continue;
            }
            if self
                .measurement_changed(snapshot, row.occupant.row, measured)
                .unwrap_or(false)
            {
                return true;
            }
        }
        false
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
        self.order_revision = next.snapshot.order_revision();
        let same_order = old.order_revision().is_some()
            && old.order_revision() == next.snapshot.order_revision();
        if super::adapter_revision(old) == revision
            || old.same_order_and_provider_sizes(next.snapshot)
        {
            self.provider_measurements = geometry.provider_measurements;
            self.measured.clone_from_index(&geometry.measured);
            self.sample = geometry.sample;
        } else if same_order {
            self.provider_measurements = true;
            let provider_measurements = self.provider_measurements;
            self.measured.clone_from_index(&geometry.measured);
            self.measured
                .retain(|entry| row_is_intrinsic(next.snapshot, provider_measurements, entry.row));
            let estimate = self.estimate(VirtualAxis::Row);
            self.measured.recalc_deltas(|row| {
                next.snapshot
                    .axis_size(VirtualAxis::Row, row, provider_measurements, estimate)
                    .ok_or_else(geometry_error)
            })?;
            self.sample = geometry.sample;
        } else {
            self.provider_measurements = true;
            if let Some(window) = next.snapshot.as_window() {
                for entry in geometry.measured.iter() {
                    let row = window
                        .index_of(VirtualAxis::Row, &entry.key)
                        .map_err(BundleError::VirtualAdapter)?;
                    if let Some(row) = row.filter(|&row| self.intrinsic(next.snapshot, row)) {
                        let base = self.provider_size(next.snapshot, VirtualAxis::Row, row)?;
                        self.measured
                            .upsert(row, entry.key.clone(), entry.size, base);
                    }
                }
            } else if next.snapshot.is_eager_estimated() {
                for entry in geometry.measured.iter() {
                    if let Some(row) = next.snapshot.lookup(&entry.key) {
                        let base = self.provider_size(next.snapshot, VirtualAxis::Row, row)?;
                        self.measured
                            .upsert(row, entry.key.clone(), entry.size, base);
                    }
                }
            }
            self.sample = geometry.sample;
        }
        self.anchor = self.restored_anchor(prior, old, next, view.precise())?;
        Ok(())
    }

    fn restored_anchor(
        &self,
        prior: &VirtualWindow,
        old: &VirtualAdapterSnapshot,
        next: WindowTracks<'_>,
        view: ReadingView,
    ) -> Result<Option<PendingAnchor>, BundleError> {
        let geometry = &prior.geometry;
        let fallback;
        let reading = if let Some(anchor) = geometry
            .anchor
            .as_ref()
            .filter(|anchor| anchor.scroll == view.scroll)
        {
            &anchor.reading
        } else if geometry.reading_scroll == Some(view.scroll) {
            &geometry.reading
        } else {
            // Input can scroll between the last flush and adapter publication. In that
            // case use keys admitted under the previous revision, even if its oracle advanced.
            fallback = geometry.sample_reading(prior.tracks(old), view, false)?;
            &fallback
        };
        self.resolve_reading(next, view, reading)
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
        let scroll = Self::reading_offset(self.anchor.as_ref(), view);
        self.sample_at(tracks, view.axes, scroll, lookup_unrealized)
    }

    fn reading_offset(anchor: Option<&PendingAnchor>, view: ReadingView) -> [f64; 2] {
        anchor
            .filter(|anchor| anchor.scroll == view.scroll)
            .map_or(view.scroll, |anchor| anchor.target)
    }

    fn sample_at(
        &self,
        tracks: WindowTracks<'_>,
        axes: [Option<VirtualAxis>; 2],
        scroll: [f64; 2],
        lookup_unrealized: bool,
    ) -> Result<[Option<SavedReading>; 2], BundleError> {
        let mut reading = [None, None];
        let signs = [self.inline_sign(), 1.0];
        for (component, axis) in axes.into_iter().enumerate() {
            let Some(axis) = axis else { continue };
            let scroll = scroll[component] * signs[component];
            if scroll <= 0.0 {
                continue;
            }
            let past_band = scroll + tracks.band_extent(self, axis)?;
            let count = axis_count(tracks.snapshot, axis);
            let mut first = if axis == VirtualAxis::Row
                && let Some(base) = tracks.snapshot.uniform_base_extent(
                    axis,
                    self.provider_measurements,
                    self.estimate(axis),
                ) {
                self.measured.index_at_offset(base, past_band, count).0
            } else {
                let mut low = 0;
                let mut high = count;
                while low < high {
                    let mid = low + (high - low) / 2;
                    if self.offset(tracks.snapshot, axis, mid + 1)? <= past_band {
                        low = mid + 1;
                    } else {
                        high = mid;
                    }
                }
                low
            };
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
        Ok((target != view.scroll).then(|| PendingAnchor {
            scroll: view.scroll,
            target,
            reading: reading.clone(),
            layout: view.layout,
            awaiting_limit: false,
        }))
    }
}

#[derive(Clone, Copy)]
pub(super) struct ReadingView<Coordinate = f64, Axes = [Option<VirtualAxis>; 2]> {
    pub(super) scroll: [Coordinate; 2],
    pub(super) axes: Axes,
    pub(super) layout: u64,
}

impl ReadingView<f32, WindowScroll> {
    fn precise(self) -> ReadingView {
        ReadingView {
            scroll: self
                .axes
                .offset
                .unwrap_or_else(|| self.scroll.map(f64::from)),
            axes: self.axes.mapping,
            layout: self.layout,
        }
    }
}

#[derive(Clone)]
struct SavedReading {
    keys: [Option<ValueKey>; 3],
    within: f64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct WindowScroll {
    mapping: [Option<VirtualAxis>; 2],
    offset: Option<[f64; 2]>,
}

impl WindowScroll {
    pub(super) fn mapping_axes(self) -> [Option<VirtualAxis>; 2] {
        self.mapping
    }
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

fn row_is_intrinsic(
    snapshot: &VirtualAdapterSnapshot,
    provider_measurements: bool,
    row: usize,
) -> bool {
    if snapshot.is_eager_estimated() {
        return true;
    }
    snapshot
        .as_window()
        .and_then(|window| {
            let live_remeasure = window.live_remeasure();
            let axis = window.axis(VirtualAxis::Row)?;
            Some((live_remeasure, axis))
        })
        .is_some_and(|(live_remeasure, axis)| {
            matches!(&axis.sizes, VirtualAxisSize::Estimated { measured, .. }
            if live_remeasure || !provider_measurements || !measured.contains_key(&row))
        })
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
        for (adapter, windows) in &mut self.bundle.virtual_windows {
            let Some(snapshot) = self.host.virtual_adapters.get(adapter) else {
                continue;
            };
            for window in windows
                .iter_mut()
                .filter(|window| window.parent == Some(parent))
            {
                let Some(axis) = window
                    .scroll_axes(&self.bundle.nodes, tree)
                    .mapping
                    .iter()
                    .position(|axis| *axis == Some(VirtualAxis::Row))
                else {
                    continue;
                };
                if let Some(offset) =
                    window.reveal_offset(&self.bundle.nodes, tree, viewport, snapshot, key)
                {
                    let id = window.geometry.reveal_id.get_or_insert(RevealWindowId {
                        site: window.identity.reload,
                        structure_generation: self.bundle.structure_generation,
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
            .bundle
            .virtual_windows
            .get(&reveal.adapter)?
            .iter()
            .find(|window| {
                window.parent == Some(parent) && window.geometry.reveal_id == Some(reveal.window)
            })?;
        let snapshot = self.host.virtual_adapters.get(&reveal.adapter)?;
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
            .flat_map(|row| self.bundle.nodes.range(row.nodes.clone()))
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
        nodes: &super::Slots<Retained>,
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
        let tail = (start + size - span).max(0.0);
        offset[axis] = nearest_offset(offset[axis] * sign, head, tail) * sign;
        Some(offset)
    }

    fn tracks<'a>(&'a self, snapshot: &'a VirtualAdapterSnapshot) -> WindowTracks<'a> {
        WindowTracks {
            snapshot,
            admitted: &self.admitted,
            budget: self.budget,
        }
    }

    pub(super) fn scroll_axes(
        &self,
        nodes: &super::Slots<Retained>,
        tree: &UiTree,
    ) -> WindowScroll {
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

    fn owns_viewport_children(
        &self,
        spares: &[super::reload::SpareSlot],
        nodes: &super::Slots<Retained>,
        tree: &UiTree,
        parent: NodeId,
    ) -> bool {
        self.rows
            .iter()
            .flat_map(|row| row.nodes.clone())
            .chain(spares.iter().flat_map(|slot| slot.nodes.clone()))
            .filter(|&index| tree.parent(nodes[index].node) == Some(parent))
            .count()
            == tree.children(parent).len()
    }
}

impl MountedBundle {
    // The last prefix includes off-screen tracks. Test it with the same
    // constraints and measurement policy as projection, before retiring rows.
    pub(super) fn validate_window_geometry(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        window: &VirtualWindow,
        geometry: &WindowGeometry,
        snapshot: &VirtualAdapterSnapshot,
    ) -> Result<(), BundleError> {
        let Some(index) = window.parent else {
            return Ok(());
        };
        let parent = self.bundle.nodes[index].node;
        let axes = window.scroll_axes(&self.bundle.nodes, tree).mapping;
        let size = viewport_size(tree, parent);
        let estimate = match geometry.admitted_estimate {
            Some(estimate) => estimate,
            None => resolve_extents(
                self,
                store,
                tree,
                window.extents,
                index,
                self.host.environment,
                size,
            )?,
        };
        let hud_factor = style::hud_factor_in(
            &self.bundle.nodes,
            self.bundle.root_style.scale,
            Some(index),
        );
        let constraints = Constraints::new(
            tree,
            store,
            parent,
            hud_factor,
            self.host.environment,
            (axes, size),
            estimate,
        );
        let reset = geometry
            .constraints
            .as_ref()
            .is_some_and(|old| old.cross > 0. && old != &constraints);
        let provider = !reset && (geometry.revision.is_none() || geometry.provider_measurements);
        for axis in axes.into_iter().flatten() {
            let count = axis_count(snapshot, axis);
            geometry.checked_offset(
                snapshot,
                axis,
                count,
                provider,
                estimate[usize::from(axis == VirtualAxis::Column)],
                !reset,
            )?;
        }
        Ok(())
    }

    pub(super) fn admit_virtual_extents(
        &mut self,
        staging: &mut UiTree,
        tree: &UiTree,
        store: &DataStore,
        retained_parent: impl Fn(usize) -> Option<NodeId>,
    ) -> Result<(), BundleError> {
        let mut admitted = smallvec::SmallVec::<[Option<[Option<f32>; 2]>; 4]>::new();
        for window in self.bundle.virtual_windows.values().flatten() {
            let estimate = match window.parent {
                Some(parent) => {
                    let size = retained_parent(parent)
                        .map_or([0.0; 2], |parent| viewport_size(tree, parent));
                    Some(resolve_extents(
                        self,
                        store,
                        staging,
                        window.extents,
                        parent,
                        self.host.environment,
                        size,
                    )?)
                }
                None => None,
            };
            admitted.push(estimate);
        }
        for (window, estimate) in self
            .bundle
            .virtual_windows
            .values_mut()
            .flatten()
            .zip(admitted)
        {
            if let Some(estimate) = estimate {
                // Reuse the admitted estimate on publication, even if the viewport's
                // scroll configuration changes before its next layout.
                window.geometry.admitted_estimate = Some(estimate);
            }
        }
        Ok(())
    }

    pub(crate) fn reset_virtual_feedback_budget(&mut self) {
        for windows in self.bundle.virtual_windows.values_mut() {
            for window in windows {
                window.geometry.reset_feedback_budget();
            }
        }
    }

    pub(super) fn has_pending_virtual_feedback(&self, tree: &UiTree, surface: NodeId) -> bool {
        if self.bundle.root == NodeId::default()
            || self.host.tree != tree.id()
            || self.bundle.virtual_windows.is_empty()
        {
            return false;
        }
        for (adapter, windows) in &self.bundle.virtual_windows {
            let Some(snapshot) = self.host.virtual_adapters.get(adapter) else {
                continue;
            };
            for window in windows {
                let Some(parent_index) = window.parent else {
                    continue;
                };
                let parent = self.bundle.nodes[parent_index].node;
                if tree.kind(parent).is_none() {
                    continue;
                }
                if tree.interaction_root(parent) != surface
                    && !std::iter::successors(Some(parent), |&node| tree.parent(node))
                        .any(|node| node == surface)
                {
                    continue;
                }
                if window.geometry.has_pending_measurement_feedback(
                    tree,
                    parent,
                    window,
                    &self.bundle.nodes,
                    snapshot,
                ) {
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn refresh_virtual_geometry(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<bool, BundleError> {
        self.project_virtual_geometry(tree, store, |_| None, None)
    }

    pub(super) fn publish_virtual_geometry(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        adapter: &str,
        readings: &mut [PreparedReading],
    ) -> Result<bool, BundleError> {
        self.project_virtual_geometry(tree, store, |_| None, Some((adapter, readings)))
    }

    pub(super) fn prepare_virtual_reload(
        &mut self,
        staging: &mut UiTree,
        tree: &UiTree,
        store: &DataStore,
        retained: impl Fn(usize) -> Option<NodeId>,
    ) -> Result<(), BundleError> {
        self.project_virtual_geometry(
            staging,
            store,
            |index| retained(index).map(|node| (tree, node)),
            None,
        )?;
        Ok(())
    }

    pub(super) fn rebind_virtual_geometry(&mut self, live: impl Fn(NodeId) -> NodeId) {
        self.bundle.lifecycle.tables.virtual_placements =
            std::mem::take(&mut self.bundle.lifecycle.tables.virtual_placements)
                .into_iter()
                .map(|(node, placement)| (live(node), placement))
                .collect();
        self.bundle.lifecycle.tables.virtual_scrolls =
            std::mem::take(&mut self.bundle.lifecycle.tables.virtual_scrolls)
                .into_iter()
                .map(|(node, extent)| (live(node), extent))
                .collect();
    }

    fn project_virtual_geometry<'a>(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        retained_viewport: impl Fn(usize) -> Option<(&'a UiTree, NodeId)>,
        mut publication: Option<(&str, &mut [PreparedReading])>,
    ) -> Result<bool, BundleError> {
        let mut released = false;
        for scroll in self.bundle.lifecycle.tables.virtual_scrolls.values_mut() {
            *scroll = ScrollGeometry::default();
        }
        let mut resolved_estimates = smallvec::SmallVec::<[Option<[Option<f32>; 2]>; 4]>::new();
        for window in self.bundle.virtual_windows.values().flatten() {
            let estimate = if window.geometry.admitted_estimate.is_some() {
                None
            } else if let Some(parent_index) = window.parent {
                let parent = self.bundle.nodes[parent_index].node;
                let (viewport, viewport_node) =
                    retained_viewport(parent_index).unwrap_or((&*tree, parent));
                let size = viewport_size(viewport, viewport_node);
                Some(resolve_extents(
                    self,
                    store,
                    tree,
                    window.extents,
                    parent_index,
                    self.host.environment,
                    size,
                )?)
            } else {
                None
            };
            resolved_estimates.push(estimate);
        }
        let mut resolved_estimates = resolved_estimates.into_iter();
        for (adapter, windows) in &mut self.bundle.virtual_windows {
            let snapshot = self
                .host
                .virtual_adapters
                .get(adapter)
                .ok_or(rom::INVALID)?;
            for (ordinal, window) in windows.iter_mut().enumerate() {
                let resolved_estimate = resolved_estimates.next().flatten();
                let WindowScroll {
                    mapping: axes,
                    offset,
                } = window.scroll_axes(&self.bundle.nodes, tree);
                let Some(parent_index) = window.parent else {
                    continue;
                };
                let parent = self.bundle.nodes[parent_index].node;
                let mut prepared = if let Some((id, readings)) = &mut publication {
                    if adapter.as_str() != *id {
                        // The reversible flush already projected all other adapters.
                        if let Some(scroll) = self
                            .bundle
                            .lifecycle
                            .tables
                            .virtual_scrolls
                            .get_mut(&parent)
                        {
                            scroll.include(&window.geometry);
                        }
                        continue;
                    }
                    Some(std::mem::take(&mut readings[ordinal]))
                } else {
                    None
                };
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
                geometry.sync_feedback_frame(tree);
                let estimate = match geometry.admitted_estimate.take() {
                    Some(estimate) => estimate,
                    None => resolved_estimate.unwrap_or([None; 2]),
                };
                let hud_factor = style::hud_factor_in(
                    &self.bundle.nodes,
                    self.bundle.root_style.scale,
                    Some(parent_index),
                );
                let constraints = Constraints::new(
                    tree,
                    store,
                    parent,
                    hud_factor,
                    self.host.environment,
                    (axes, size),
                    estimate,
                );
                let revision = super::adapter_revision(snapshot);
                let revision_changed = geometry.projected_revision != Some(revision);
                if geometry.revision != Some(revision) {
                    if let Some(reveal) =
                        self.bundle.lifecycle.tables.scroll_reveals.get_mut(&parent)
                    {
                        reveal.adapter_changed();
                    }
                    let preserve_measured = geometry.revision.is_some_and(|prior| {
                        prior.generation == revision.generation
                            && geometry.order_revision.is_some()
                            && geometry.order_revision == snapshot.order_revision()
                    });
                    geometry.revision = Some(revision);
                    geometry.order_revision = snapshot.order_revision();
                    if !preserve_measured {
                        geometry.provider_measurements = true;
                        geometry.measured.clear();
                    }
                }
                if let Some(prepared) = &mut prepared {
                    geometry.anchor = prepared.anchor.take();
                }
                let anchor_matches_scroll = |pending: &PendingAnchor| -> bool {
                    if viewport.local_bounds(viewport_node).is_none() {
                        pending.scroll == sample.scroll
                    } else {
                        let limits = viewport.scroll_limit(viewport_node).map(f64::from);
                        let clamped = std::array::from_fn(|i| {
                            pending.scroll[i].clamp(limits[i].min(0.0), limits[i].max(0.0))
                        });
                        sample.scroll == clamped
                    }
                };
                let mut pending_reading: Option<[Option<SavedReading>; 2]> = None;
                let mut needs_anchor_resolve = false;
                let mut preserve_awaiting_limit = false;
                if let Some(pending) = &geometry.anchor {
                    if anchor_matches_scroll(pending) {
                        pending_reading = Some(pending.reading.clone());
                        preserve_awaiting_limit =
                            pending.awaiting_limit && pending.layout == sample.layout;
                    } else {
                        geometry.anchor = None;
                    }
                }
                let constraints_changed = geometry.constraints.as_ref() != Some(&constraints);
                if prepared.is_none()
                    && constraints_changed
                    && geometry
                        .constraints
                        .as_ref()
                        .is_some_and(|constraints| constraints.cross > 0.0)
                {
                    if pending_reading.is_none() {
                        pending_reading = Some(geometry.sample_reading(tracks, view, true)?);
                    }
                    geometry.provider_measurements = false;
                    geometry.measured.clear();
                    needs_anchor_resolve = true;
                    preserve_awaiting_limit = false;
                }
                geometry.constraints = Some(constraints);
                // A retained viewport applies scroll compensation after the next
                // live layout. Sampling its geometry here leaves its scroll state intact.
                let reveal_owns_scroll = self
                    .bundle
                    .lifecycle
                    .tables
                    .scroll_reveals
                    .get(&parent)
                    .is_some_and(|reveal| reveal.owns_scroll(viewport));
                if reveal_owns_scroll {
                    geometry.anchor = None;
                    pending_reading = None;
                    needs_anchor_resolve = false;
                }
                let sample_changed = constraints_changed || geometry.sample != Some(sample);
                let mut mutated_geometry = false;
                // During publication the bounds still belong to the outgoing rows.
                // Only a fresh layout can supply measurements for their replacements.
                if prepared.is_none()
                    && (sample_changed || revision_changed)
                    && let Some(component) =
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
                        if row.public_geometry && geometry.intrinsic(snapshot, row.occupant.row) {
                            let size = self
                                .bundle
                                .nodes
                                .range(row.nodes.clone())
                                .filter(|node| node.parent == window.parent && !node.secret)
                                .filter_map(|node| tree.local_bounds(node.node))
                                .map(|bounds| [bounds.width, bounds.height][component])
                                .filter(|size| size.is_finite() && *size > 0.0)
                                .fold(0.0, f32::max);
                            if size > 0.0 {
                                if let Some((_, _, prior)) = measured
                                    .last_mut()
                                    .filter(|(index, _, _)| *index == row.occupant.row)
                                {
                                    *prior = prior.max(size);
                                } else {
                                    let key = match &row.occupant.key {
                                        VirtualItemKey::Row(key)
                                        | VirtualItemKey::Cell { row: key, .. } => key,
                                    };
                                    measured.push((row.occupant.row, key.clone(), size));
                                }
                            }
                        }
                    }
                    let mut changed = false;
                    for &(row, _, new_size) in &measured {
                        if geometry.measurement_changed(snapshot, row, new_size)? {
                            changed = true;
                            break;
                        }
                    }
                    let capacity = self
                        .host
                        .inputs
                        .virtual_measured_capacity
                        .unwrap_or(DEFAULT_MEASURED_CAPACITY);
                    if changed || geometry.measured.len() > capacity {
                        if pending_reading.is_none() && !reveal_owns_scroll {
                            pending_reading = Some(geometry.sample_reading(tracks, view, true)?);
                        }
                        if changed {
                            for (row, key, new_size) in measured.drain(..) {
                                if geometry.measurement_changed(snapshot, row, new_size)? {
                                    let base =
                                        geometry.provider_size(snapshot, VirtualAxis::Row, row)?;
                                    geometry.measured.upsert(row, key, new_size, base);
                                }
                            }
                            mutated_geometry = true;
                        }
                        let sign = if component == 0 {
                            geometry.inline_sign()
                        } else {
                            1.0
                        };
                        let center =
                            sample.scroll[component] * sign + f64::from(size[component]) * 0.5;
                        let evicted =
                            geometry.trim_measurements(snapshot, &window.rows, capacity, center)?;
                        if evicted > 0 {
                            mutated_geometry = true;
                        }
                        if changed || evicted > 0 {
                            needs_anchor_resolve = true;
                            preserve_awaiting_limit = false;
                        }
                    }
                    geometry.measurement_scratch = measured;
                }
                if needs_anchor_resolve
                    && !reveal_owns_scroll
                    && let Some(reading) = pending_reading.as_ref()
                {
                    geometry.anchor = geometry.resolve_reading(tracks, view, reading)?;
                    if preserve_awaiting_limit && let Some(anchor) = &mut geometry.anchor {
                        anchor.awaiting_limit = true;
                    }
                }
                let prospective_extent: [f32; 2] = if geometry.anchor.is_some() {
                    let [w, h] = axes.map(|axis| {
                        axis.map_or(Ok(0.0), |axis| {
                            geometry
                                .offset(snapshot, axis, axis_count(snapshot, axis))
                                .map(|extent| extent as f32)
                        })
                    });
                    [w?, h?]
                } else {
                    geometry.scroll_extent
                };
                if retained.is_none()
                    && let Some(pending) = geometry.anchor.take()
                {
                    if tree.local_bounds(parent).is_none() {
                        geometry.anchor = Some(pending);
                    } else {
                        let limits = tree.scroll_limit(parent).map(f64::from);
                        let clamped = std::array::from_fn(|i| {
                            pending.scroll[i].clamp(limits[i].min(0.0), limits[i].max(0.0))
                        });
                        if sample.scroll == clamped {
                            if pending.awaiting_limit && pending.layout == sample.layout {
                                geometry.anchor = Some(pending);
                            } else {
                                let delta = std::array::from_fn(|i| pending.target[i] - clamped[i]);
                                let inline_sign = geometry.inline_sign();
                                let exceeds_limit = (0..2).any(|i| {
                                    if axes[i].is_none()
                                        || delta[i].abs() <= 1e-4
                                        || tree.has_non_wheel_scroll_lease(parent, i)
                                    {
                                        return false;
                                    }
                                    let lo = limits[i].min(0.0);
                                    let hi = limits[i].max(0.0);
                                    let target_clamped = pending.target[i].clamp(lo, hi);
                                    if (target_clamped - pending.target[i]).abs() <= 1e-4 {
                                        return false;
                                    }
                                    let next_limit = (f64::from(prospective_extent[i])
                                        - f64::from(sample.size[i]))
                                    .max(0.0);
                                    let next_signed = if i == 0 && inline_sign < 0.0 {
                                        -next_limit
                                    } else {
                                        next_limit
                                    };
                                    let next_lo = next_signed.min(0.0);
                                    let next_hi = next_signed.max(0.0);
                                    (pending.target[i].clamp(next_lo, next_hi) - target_clamped)
                                        .abs()
                                        > 1e-4
                                });
                                let _ = tree.compensate_prepend_f64(parent, delta);
                                sample.scroll = tree.scroll_offset_f64(parent);
                                view.scroll = sample.scroll;
                                mutated_geometry = true;
                                if exceeds_limit
                                    && (0..2).any(|i| {
                                        axes[i].is_some()
                                            && !tree.has_non_wheel_scroll_lease(parent, i)
                                            && (sample.scroll[i] - pending.target[i]).abs() > 1e-4
                                    })
                                {
                                    geometry.anchor = Some(PendingAnchor {
                                        scroll: sample.scroll,
                                        target: pending.target,
                                        reading: pending.reading,
                                        layout: sample.layout,
                                        awaiting_limit: true,
                                    });
                                }
                            }
                        }
                    }
                }
                let origin = sample.rebase();
                if origin != [0.0; 2]
                    && window.owns_viewport_children(
                        self.bundle
                            .virtual_spares
                            .get(&(adapter.clone(), ordinal))
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
                        &self.bundle.nodes,
                        tree,
                        parent,
                    )
                {
                    sample.origin = origin;
                }
                let geometry = &mut window.geometry;
                if revision_changed
                    || sample_changed
                    || mutated_geometry
                    || geometry.sample != Some(sample)
                {
                    geometry.reading = if let Some(prepared) = prepared {
                        let actual = WindowGeometry::reading_offset(geometry.anchor.as_ref(), view);
                        if actual == prepared.sampled_at {
                            prepared.reading
                        } else {
                            // A competing scroll writer or a clamp can reject compensation.
                            // Only admitted keys are available at this different offset.
                            geometry.sample_reading(tracks, view, false)?
                        }
                    } else {
                        geometry.sample_reading(tracks, view, true)?
                    };
                    geometry.reading_scroll = Some(view.scroll);
                    if axes != [None; 2]
                        && let Entry::Vacant(entry) =
                            self.bundle.lifecycle.tables.virtual_scrolls.entry(parent)
                    {
                        tree.node_mut(parent)
                            .map_err(tree_error)?
                            .edit_style(|style| style.overflow_anchor = OverflowAnchor::None)
                            .map_err(tree_error)?;
                        entry.insert(ScrollGeometry::default());
                    }
                    window.geometry.scroll_extent = WindowProjection {
                        snapshot,
                        nodes: &self.bundle.nodes,
                        placements: &mut self.bundle.lifecycle.tables.virtual_placements,
                        computed: &mut self.bundle.lifecycle.tables.computed_styles,
                        sample,
                        tree,
                    }
                    .project(window, |index| {
                        released = true;
                        if let Some(dirty) = &mut self.bundle.lifecycle.invalidation {
                            dirty.mark_node(index);
                        }
                    })?;
                    window.geometry.sample = Some(sample);
                    window.geometry.projected_revision = Some(revision);
                    window.geometry.geometry_version =
                        window.geometry.geometry_version.wrapping_add(1);
                    if mutated_geometry {
                        window.geometry.feedback_passes_this_frame =
                            window.geometry.feedback_passes_this_frame.saturating_add(1);
                    }
                }
                if let Some(scroll) = self
                    .bundle
                    .lifecycle
                    .tables
                    .virtual_scrolls
                    .get_mut(&parent)
                {
                    scroll.include(&window.geometry);
                }
            }
        }
        self.publish_virtual_extents(tree)?;
        Ok(released)
    }

    pub(super) fn publish_virtual_extents(&self, tree: &mut UiTree) -> Result<(), BundleError> {
        for (&parent, scroll) in &self.bundle.lifecycle.tables.virtual_scrolls {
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
    nodes: &'a super::Slots<Retained>,
    placements: &'a mut FxHashMap<NodeId, Placement>,
    computed: &'a mut FxHashMap<NodeId, style::ComputedStyle>,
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
            computed,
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
                    // Geometry edits bypass style publication. Mirror them in
                    // the cache so moving a row keeps its resolved calc table.
                    if let Some(cached) = computed.get_mut(&root.node) {
                        cached.apply_placement(&placement);
                    }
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

// A short row must fit inside the viewport. An oversized row must cover it.
fn nearest_offset(current: f64, head: f64, tail: f64) -> f64 {
    if !head.is_finite() || !tail.is_finite() {
        return current;
    }
    current.clamp(head.min(tail), head.max(tail))
}

#[test]
fn nearest_reveal_preserves_a_viewport_inside_an_oversized_row() {
    for (current, expected) in [(50., 100.), (200., 200.), (350., 300.)] {
        assert_eq!(nearest_offset(current, 100., 400. - 100.), expected);
    }
    for bound in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(nearest_offset(80., bound, 12.), 80.);
        assert_eq!(nearest_offset(80., 12., bound), 80.);
    }
    assert_eq!(nearest_offset(80., 100., 150. - 100.), 80.);
}
