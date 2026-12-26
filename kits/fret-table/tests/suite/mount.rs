mod support;

use std::{sync::Arc, time::Duration};

use fret_core::{
    ActiveInputDevice, CommitPolicy, InputDeviceId, InputEvent, NodeKind, PointerButton,
    PointerDispatchOptions, PointerId, PseudoState, SeatId, UiTree, UiValue, WriteBinding,
    input::{DragKindId, DragPayload, KeyCode, KeyStroke, Modifiers, NavDirection, PointerPhase},
    layout::{LayoutPass, OverflowAnchor, Size, ViewportMetrics},
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsFlags, SemanticsRole},
};
use fret_data::expr::CompiledExpr;
use fret_table::{
    CellKey, ColumnDef, ColumnPin, DATA_TABLE_TAG, DEFAULT_ROW_HEIGHT, Filter, MountedTable,
    PoolChange, Row, SelectionMode, SortColumn, SortDirection, TableNodeChange, TableRowKey,
    TableWindow, WindowRequest,
};
use support::{
    Fixture, SOURCE, cell, layout, layout_and_settle, mount_window, reconcile, row, set_columns,
    settle_and_audit, through_clip, window_request,
};

// Include each group here to preserve the existing libtest names.
include!("mount/column_resize.rs");
include!("mount/composable_sections.rs");
include!("mount/lifecycle.rs");
include!("mount/row_measurement.rs");
include!("mount/viewport.rs");
include!("mount/focus.rs");
include!("mount/selection.rs");
include!("mount/recycling.rs");
