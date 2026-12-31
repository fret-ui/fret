//! Shared native IME state and platform adapters.

use fret_core::text::{
    TextCompositionState, TextInputOutcome, TextInputProjection, TextInputRequest, TextInputTarget,
    TextLayoutCache,
};
use std::ops::Range;
use std::time::{Duration, Instant};

use fret_core::{
    ImePurpose, InputEvent, KeyCode, NodeId, OccupantId, SeatId, TreeId, Utf16Range,
    text::{DocRevision, TextTargetStamp},
};
#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
use fret_core::{ImeQuery, SurfaceMapping};
use fret_driver::native::{ImeHandoffSession, ImeWindowEvent};
use winit::event::Ime;

use super::super::{
    HostedSurface,
    input::{ime_input, native_ime_consumes_terminating_key},
};
#[cfg(any(test, not(target_os = "windows")))]
use super::window_seam::PlatformWindowSeam;
#[cfg(test)]
use super::{CaretClock, SurfaceCoordinates};
use super::{NativeWindow, PLATFORM_RETRY_DELAY};
#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
use crate::{HostSessionDriver, PlatformEffect};
use crate::{ImeOwner, ImePublication, SurfaceId, session::ImeKind};
use fret_core::text::{TextCompositionStamp, TextContentStamp, TextInputStamp};

mod builtin;
pub use builtin::BuiltinTextTarget;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(in crate::session) use macos::AppKitInput;
mod desktop;
#[cfg(target_os = "macos")]
pub(crate) use desktop::ImeSegment;
#[cfg(target_os = "windows")]
pub(in crate::session) use desktop::windows_clauses;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(all(target_os = "windows", test))]
pub(super) use windows::WindowsImeSeam;

mod dispatch;
mod surrounding;
mod sync;
mod target;

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) use target::ime_query_for;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use target::mark_matches;

/// Candidate rectangles sent to the platform use window logical pixels.
#[derive(Debug, PartialEq)]
pub(in crate::session) enum ImeUpdate {
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    Enable([f64; 4]),
    Disable,
    #[cfg(any(test, not(target_os = "windows")))]
    CursorArea([f64; 4]),
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    Surrounding {
        text: String,
        cursor: usize,
        anchor: usize,
    },
}

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
#[derive(Clone, Copy)]
struct ImeArea {
    physical: [f32; 4],
    dpi: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeTarget {
    surface: SurfaceId,
    tree: TreeId,
    owner: ImeOwner,
    identity: u64,
    focus_revision: u64,
}

/// Only mutation credentials participate in native session comparisons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EditIdentity {
    kind: ImeKind,
    target: TextTargetStamp,
    content: TextContentStamp,
    composition: TextCompositionStamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session) struct ImeSessionStamp {
    surface: SurfaceId,
    occupant: OccupantId,
    ime_session_epoch: u64,
    doc_revision: EditIdentity,
}

// Capture the actual publication before application callbacks can replace it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WrittenInput {
    owner: ImeOwner,
    stamp: TextInputStamp,
    phase: TextCompositionState,
}

/// A successful target call is final even if the native projection cannot be reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session) struct NativeInputResult {
    pub(in crate::session) outcome: TextInputOutcome,
    pub(in crate::session) shadow_valid: bool,
    written: Option<WrittenInput>,
}

#[derive(Debug)]
pub(in crate::session) struct NativePreedit {
    occupant: OccupantId,
    revision: DocRevision,
    epoch: u64,
    clauses: Vec<fret_core::text::PreeditClause>,
}

#[derive(PartialEq, Eq)]
struct SurroundingSnapshot {
    stamp: ImeSessionStamp,
    excerpt: Range<usize>,
    selection: [usize; 2],
}

#[derive(Default)]
struct ImeConfirmKeys {
    ending: Option<(ImeTarget, Instant)>,
    held: Vec<fret_core::KeyStroke>,
    confirmed: Option<ImeTarget>,
}

#[derive(Default)]
pub(super) struct ImeCache {
    handoff: ImeHandoffSession<Option<ImeTarget>>,
    #[cfg(target_os = "linux")]
    linux: fret_platform_linux::LinuxImeAdapter<ImeSessionStamp>,
    #[cfg(target_os = "linux")]
    linux_cancel_retry: Option<WrittenInput>,
    #[cfg(target_os = "macos")]
    appkit: Option<macos::Publication>,
    #[cfg(all(
        target_os = "macos",
        any(test, feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    builtin_frame: Option<Box<ImePublication>>,
    #[cfg(target_os = "windows")]
    windows_stamp: Option<[u64; 4]>,
    enable_retry_at: Option<Instant>,
    target: Option<ImeTarget>,
    occupant: Option<OccupantId>,
    ime_session_epoch: u64,
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    last_sent_ime_area: Option<ImeArea>,
    #[cfg(target_os = "windows")]
    windows_area: Option<Option<fret_platform_windows::PhysicalRect>>,
    #[cfg(target_os = "windows")]
    imm_document: Option<ImeSessionStamp>,
    surrounding: Option<SurroundingSnapshot>,
    confirm_keys: ImeConfirmKeys,
}

#[cfg(test)]
mod ime_session_tests;

#[cfg(test)]
#[path = "test_support/native_text.rs"]
mod native_text;
